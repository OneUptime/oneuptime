//! FIFO BFS DAG workflow execution engine, durable suspension/resume, sub-workflow
//! authority checks, approval resumption, and `Workflow:TimeoutJobs` cursor-paginated sweeper.
//!
//! The steps run, the order they run in, and why a run ends are Node's
//! `RunWorkflow`: a run that ends early logs the sentence Node logs, as do a
//! dry run, pinned outputs and a suspension. Not ported yet, so different
//! from Node, are the run's record around that: Node writes every log line
//! with a timestamp, cut to a maximum length, and logs each step as
//! "Executing Component", "Component Args", "Component Logs", "Data Returned"
//! and "Executing Port" lines; it opens a test run's log with who started it
//! (a request here carries only their id); it keeps the step trace in the
//! `WorkflowStepTrace` shape the dashboard reads (`StepTrace.ts`) and the
//! resume state in its own shape. This engine logs a step's own lines and its
//! failure, and keeps traces and resume state in the shapes in `types.rs`.
//!
//! A `{{...}}` reference in a step's setting that resolves to nothing is left
//! as literal text, as in Node, and said out loud: a "Warning:" line in the
//! run's log, and a warning on the step naming the setting and the reference,
//! which marks the setting Did not resolve in the Steps view. A run started
//! with `failOnUnresolvedReferences` fails that step instead
//! (`RunWorkflow.logUnresolvedReferences`). The warning names the setting by
//! its id where Node named it by its title, which needs the component
//! catalogue this server does not have.

use crate::child_workflow::{assert_run_may_start, EngineChildInvoker};
use crate::components::{
    default_dns_lookup, ApprovalDecision, ApprovalRecord, ApprovalStatus, ApprovalStore,
    BaseModelStore, ChildWorkflowInvoker, ComponentDescriptor, ComponentRegistry,
    ComponentRunContext, IntegrationBackend,
};
use crate::principal::{RunAsGrant, RunPrincipal};
use crate::redaction::{
    cap_workflow_logs_text, get_secret_values_for_redaction, get_secret_workflow_variable_values,
    redact_secrets_from_json, redact_secrets_from_string, redact_sensitive_fields, SensitiveValues,
    DEFAULT_MAX_WORKFLOW_LOG_CHARS,
};
use crate::run_records::RunRecordRead;
use crate::template::{
    refresh_referenced_oauth_variables, unresolved_references, EmptyValueOptions,
    OAuth2TokenRefresher, StorageMap, TemplateEngine, UnreadableJsonArgument,
};
use crate::types::{
    ExecuteWorkflowRequest, ResumeState, UnhandledStepFailure, WorkflowDefinition, WorkflowError,
    WorkflowLogRecord, WorkflowNode, WorkflowStatus, WorkflowStepTraceEntry,
    WorkflowStepTraceWarning, WorkflowVariable, WorkflowWebhookState, DEFAULT_SCRIPT_TIMEOUT_MS,
    DEFAULT_WORKFLOW_TIMEOUT_MS, WORKFLOW_MAX_RESUME_DATA_BYTES,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::trial_features::{
    workflow_component_calls_out, NothingHeldBack, TrialFeatureGate, TrialHeldBackFeature,
};
use ou_db_pg::InteractionProps;
use ou_http_kit::SsrfPolicy;
use ou_runtime::app_metrics::automation;
use ou_sandbox::{DnsLookup, HttpBridge, SandboxRunner};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Written into the log of a run queued before its workflow was archived
/// (`WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE`).
pub const WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE: &str =
    "Workflow was archived before this run started, so it did not run.";
/// Written into the log of a run that was waiting when its workflow was
/// archived (`WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE`).
pub const WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE: &str =
    "Workflow was archived while it was waiting. Cancelling the run.";
/// The line a dry run's log opens with.
pub const DRY_RUN_STARTED_LINE: &str = "Dry run (simulated): evaluating triggers, conditions, branches, and templates without executing external side effects.";
/// Written into the log of a run of a workflow with no trigger to start from.
pub const NO_STEPS_TO_RUN_MESSAGE: &str = "This workflow has no components to execute. Please open the workflow and add a Trigger (e.g. a Manual trigger) along with at least one component connected to it.";
/// Written into the log of a waiting run whose resume state is gone (Node's
/// refusal to resume it).
pub const RESUME_STATE_NOT_FOUND_MESSAGE: &str = "Cannot resume workflow run: execution state not found. The run may have already completed or been cleaned up.";
/// Written into the log of a run that was waiting when its workflow was turned off.
pub const WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE: &str =
    "Workflow was disabled while it was waiting. Cancelling the run.";
/// The refusal of a run of a workflow that is turned off (`WORKFLOW_TURNED_OFF_MESSAGE`).
pub const WORKFLOW_TURNED_OFF_MESSAGE: &str = "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again.";

/// Default batch size for cursor-paginated `Workflow:TimeoutJobs` sweeps.
pub const TIMEOUT_SWEEPER_BATCH_SIZE: usize = 500;
/// Grace period for `Scheduled` runs before timing out (`5 minutes`).
pub const SCHEDULED_TIMEOUT_SECS: i64 = 5 * 60;
/// Grace period past `resumeAt` for `Waiting` runs before timing out (`10 minutes`, as Node's
/// `Workflow:TimeoutJobs`).
pub const WAITING_TIMEOUT_SECS: i64 = 10 * 60;
/// Minimum stale threshold for `Running` zombie runs (`10 minutes`).
pub const MIN_RUNNING_STALE_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// Computes the stale threshold for `Running` workflows: `max(2 * workflow_timeout_ms, 10m)`.
pub fn running_workflow_stale_threshold_ms(workflow_timeout_ms: u64) -> u64 {
    workflow_timeout_ms
        .saturating_mul(2)
        .max(MIN_RUNNING_STALE_TIMEOUT_MS)
}

/// A future boxed where it is made: the code it runs is compiled once, in
/// this crate, however many crates await it (an `async fn` is compiled again
/// in every crate that awaits it).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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
        // Text, flags and JSON values only, so the request always serializes.
        let data = serde_json::to_value(&job.request).unwrap_or_default();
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

/// In-memory `WorkflowQueue` recording all enqueued jobs (including delayed resumes).
#[derive(Debug, Default)]
pub struct InMemoryWorkflowQueue {
    jobs: Mutex<Vec<QueuedWorkflowJob>>,
}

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

    /// Lists all enabled, non-archived workflows configured with `triggerId = 'schedule'`.
    async fn list_scheduled_workflows(&self) -> Result<Vec<WorkflowDefinition>, WorkflowError> {
        Ok(Vec::new())
    }

    /// Checks whether `project_id`'s subscription plan refuses a new workflow run right now
    /// (`QueueWorkflow.checkPlan`), returning `Some(reason)` when refused.
    async fn check_plan_refusal(&self, _project_id: &str) -> Result<Option<String>, WorkflowError> {
        Ok(None)
    }

    /// Increments `project_id`'s cached rolling 30-day workflow run count after a run is
    /// scheduled (`QueueWorkflow.incrementMonthlyWorkflowRunCount`, `#14693`).
    async fn increment_monthly_workflow_run_count(&self, _project_id: &str) {}

    /// Resolves the active [`RunAsGrant`] for `workflow` when a run starts or resumes
    /// (`WorkflowRunAsAuthority.resolveForRun`).
    async fn resolve_run_as_grant(
        &self,
        workflow: &WorkflowDefinition,
    ) -> Result<RunAsGrant, WorkflowError> {
        Ok(crate::run_as::grant_from_workflow_run_as(&workflow.run_as))
    }

    /// Whether the caller `access.props` stands for may start a run of `workflow` by hand - the
    /// whole of it, again, or one step - past the permission the route asked first
    /// (`WorkflowRunAccess.assertMayRunWorkflow`, `assertMayRunStep`): they hold what the
    /// workflow runs as, and the workflow is one their grant reaches. Refused with
    /// [`WorkflowError::NotAuthorized`]. A store with no database has nothing more to ask.
    async fn assert_may_run_by_hand(
        &self,
        _workflow: &WorkflowDefinition,
        _access: &RunByHand<'_>,
    ) -> Result<(), WorkflowError> {
        Ok(())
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
}

/// Who starts a run of a workflow by hand, and with which of their grants
/// ([`WorkflowStore::assert_may_run_by_hand`]).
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
    /// What a refusal says (`WORKFLOW_RUN_REFUSED_MESSAGE`, `WORKFLOW_STEP_RUN_REFUSED_MESSAGE`).
    pub refusal: &'a str,
}

/// Outcome of queueing a new workflow run through [`enqueue_workflow_run`]
/// (`QueueWorkflow.addWorkflowToQueue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueuedWorkflowRun {
    /// A `Scheduled` `WorkflowLog` row was created and a `Workflow:Run` job was queued.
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
/// incoming-email, model-trigger, child-workflow, and scheduled runs:
/// validates archived / enabled / blocked-project / plan gates, creates the initial
/// `WorkflowLog` row (`Scheduled` or `Workflow Count Exceeded`), and enqueues a `Workflow:Run`
/// job carrying that `workflowLogId`.
pub async fn enqueue_workflow_run(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    mut request: ExecuteWorkflowRequest,
    idempotency_key: Option<String>,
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
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let trigger_values = kept_trigger_values(&request);

    if let Some(refusal) = store.check_plan_refusal(&wf.project_id).await? {
        let log_line = format!("{}: {refusal}", crate::run_queue::run_log_time(now));
        store
            .save_log(WorkflowLogRecord {
                id: log_id.clone(),
                project_id: wf.project_id.clone(),
                workflow_id: wf.id.clone(),
                workflow_status: WorkflowStatus::WorkflowCountExceeded,
                logs: log_line,
                step_trace: Vec::new(),
                trigger_values,
                resume_data: None,
                resume_at: None,
                created_at: now,
                started_at: None,
                updated_at: now,
                completed_at: Some(now),
                started_by_user_id: request.started_by_user_id.clone(),
                run_as: wf.run_as.clone(),
                is_test_run: request.is_test_run,
                is_dry_run: request.is_dry_run,
            })
            .await?;
        return Ok(EnqueuedWorkflowRun::RefusedByPlan {
            workflow_log_id: log_id,
            refusal,
        });
    }

    let scheduled_line = format!(
        "{}: Workflow {} Scheduled.",
        crate::run_queue::run_log_time(now),
        wf.id
    );
    store
        .save_log(WorkflowLogRecord {
            id: log_id.clone(),
            project_id: wf.project_id.clone(),
            workflow_id: wf.id.clone(),
            workflow_status: WorkflowStatus::Scheduled,
            logs: scheduled_line,
            step_trace: Vec::new(),
            trigger_values,
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: None,
            updated_at: now,
            completed_at: None,
            started_by_user_id: request.started_by_user_id.clone(),
            run_as: wf.run_as.clone(),
            is_test_run: request.is_test_run,
            is_dry_run: request.is_dry_run,
        })
        .await?;
    store
        .increment_monthly_workflow_run_count(&wf.project_id)
        .await;

    request.workflow_log_id = Some(log_id.clone());
    queue
        .enqueue(QueuedWorkflowJob {
            request,
            delay_ms: 0,
            idempotency_key: idempotency_key.or_else(|| Some(log_id.clone())),
        })
        .await?;

    Ok(EnqueuedWorkflowRun::Scheduled {
        workflow_log_id: log_id,
    })
}

/// Minimum interval between writes of the same webhook error reason
/// (`HUNTRESS_ERROR_RECORD_INTERVAL_MS` = 60 seconds).
pub const HUNTRESS_ERROR_RECORD_INTERVAL_MS: i64 = 60 * 1000;

/// Thread-safe in-memory `WorkflowStore` suitable for unit, integration, and HTTP tests.
#[derive(Debug, Default)]
pub struct InMemoryWorkflowStore {
    workflows: Mutex<BTreeMap<String, WorkflowDefinition>>,
    variables: Mutex<Vec<WorkflowVariable>>,
    logs: Mutex<BTreeMap<String, WorkflowLogRecord>>,
    schedules: Mutex<BTreeMap<String, Option<String>>>,
    webhook_states: Mutex<BTreeMap<String, WorkflowWebhookState>>,
    blocked_projects: Mutex<BTreeSet<String>>,
}

impl InMemoryWorkflowStore {
    /// Registers or updates a workflow definition.
    pub fn upsert_workflow(&self, wf: WorkflowDefinition) {
        self.workflows.lock().insert(wf.id.clone(), wf);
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

    /// Records the reconciled schedule cron string for a workflow.
    pub fn set_reconciled_schedule(&self, workflow_id: &str, cron: Option<String>) {
        self.schedules.lock().insert(workflow_id.to_string(), cron);
    }

    /// Reads the reconciled schedule cron string for a workflow.
    pub fn reconciled_schedule(&self, workflow_id: &str) -> Option<Option<String>> {
        self.schedules.lock().get(workflow_id).cloned()
    }
}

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

    async fn list_scheduled_workflows(&self) -> Result<Vec<WorkflowDefinition>, WorkflowError> {
        Ok(self
            .workflows
            .lock()
            .values()
            .filter(|wf| {
                wf.is_enabled && !wf.is_archived && wf.trigger_id.as_deref() == Some("schedule")
            })
            .cloned()
            .collect())
    }
}

/// A stand-in OAuth 2.0 refresher for tests, failing every request: a production engine is
/// built with [`crate::oauth2_token::PgOAuth2TokenRefresher`] ([`WorkflowEngine::new`]).
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopOAuth2Refresher;

#[cfg(any(test, feature = "testing"))]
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

/// Configuration for [`WorkflowEngine`].
#[derive(Debug, Clone)]
pub struct WorkflowEngineConfig {
    /// Global workflow timeout (`WorkflowTimeoutInMs`, default 120s).
    pub workflow_timeout_ms: u64,
    /// Per-script JS timeout (`WorkflowScriptTimeoutInMS`, default 5s).
    pub script_timeout_ms: u64,
    /// Maximum log characters retained via head+tail truncation (default 512 KiB).
    pub max_log_chars: usize,
    /// Maximum serialized `resumeData` bytes (default 1 MiB).
    pub max_resume_data_bytes: usize,
    /// SSRF egress policy for API components and JS sandbox.
    pub ssrf_policy: SsrfPolicy,
}

/// The smallest `WORKFLOW_MAX_LOG_CHARS` and `WORKFLOW_MAX_RESUME_DATA_BYTES`
/// take; below it the default holds (Node's `getMaxWorkflowLogChars`).
pub const MIN_WORKFLOW_LIMIT: usize = 1024;

/// The caps on a run's stored text (#14400): `WORKFLOW_MAX_LOG_CHARS` (the
/// characters of its log kept, its head and tail, default 512 KiB) and
/// `WORKFLOW_MAX_RESUME_DATA_BYTES` (what a sleeping run keeps to resume,
/// default 1 MiB). Each is a whole number of at least 1024, else its default
/// with a warning.
pub fn workflow_storage_limits(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> (usize, usize) {
    let mut read = |key: &str, default: usize| {
        let value = env.parse_int(
            key,
            i64::try_from(default).unwrap_or(i64::MAX),
            Some(i64::try_from(MIN_WORKFLOW_LIMIT).unwrap_or(1024)),
            None,
            warnings,
        );
        usize::try_from(value).unwrap_or(default)
    };
    (
        read("WORKFLOW_MAX_LOG_CHARS", DEFAULT_MAX_WORKFLOW_LOG_CHARS),
        read(
            "WORKFLOW_MAX_RESUME_DATA_BYTES",
            WORKFLOW_MAX_RESUME_DATA_BYTES,
        ),
    )
}

impl WorkflowEngineConfig {
    /// Builds a [`WorkflowEngineConfig`] from `env` as [`Self::from_lookup`]
    /// does, with each setting it does not take in `warnings`.
    pub fn from_env(
        env: &ou_config::EnvSource,
        warnings: &mut Vec<ou_config::ConfigWarning>,
    ) -> Self {
        let (max_log_chars, max_resume_data_bytes) = workflow_storage_limits(env, warnings);
        Self {
            max_log_chars,
            max_resume_data_bytes,
            ..Self::from_lookup(|key| env.get(key).map(ToString::to_string))
        }
    }

    /// Builds a [`WorkflowEngineConfig`] reading `WORKFLOW_TIMEOUT_IN_MS`,
    /// `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`, `ALLOW_PRIVATE_NETWORK_WEBHOOKS`,
    /// `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`, `WORKFLOW_MAX_LOG_CHARS` and
    /// `WORKFLOW_MAX_RESUME_DATA_BYTES` from `lookup` (`#14456` F3/F4, `#14459`
    /// F8, `#14400`).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let parse_u64 = |key: &str, default: u64| {
            lookup(key)
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|&v| v > 0)
                .unwrap_or(default)
        };
        let workflow_timeout_ms = parse_u64("WORKFLOW_TIMEOUT_IN_MS", DEFAULT_WORKFLOW_TIMEOUT_MS);
        let script_timeout_ms =
            parse_u64("WORKFLOW_SCRIPT_TIMEOUT_IN_MS", DEFAULT_SCRIPT_TIMEOUT_MS);
        let ssrf_policy = ou_notifications::custom_channel::ssrf_policy_from_webhook_env(
            lookup("ALLOW_PRIVATE_NETWORK_WEBHOOKS").as_deref(),
            lookup("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST").as_deref(),
        );
        let limits_env = ou_config::EnvSource::from_pairs(
            ["WORKFLOW_MAX_LOG_CHARS", "WORKFLOW_MAX_RESUME_DATA_BYTES"]
                .into_iter()
                .filter_map(|key| lookup(key).map(|value| (key, value))),
        );
        let (max_log_chars, max_resume_data_bytes) =
            workflow_storage_limits(&limits_env, &mut Vec::new());
        Self {
            workflow_timeout_ms,
            script_timeout_ms,
            max_log_chars,
            max_resume_data_bytes,
            ssrf_policy,
        }
    }

    /// Builds a [`WorkflowEngineConfig`] from the current process environment.
    pub fn from_process_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }
}

impl Default for WorkflowEngineConfig {
    fn default() -> Self {
        Self::from_process_env()
    }
}

/// Core DAG workflow execution engine.
#[derive(Debug)]
pub struct WorkflowEngine {
    /// Engine limits and SSRF config.
    pub config: WorkflowEngineConfig,
    /// Built-in + Schema-IR component registry.
    pub registry: Arc<ComponentRegistry>,
    /// Workflow & log persistence store.
    pub store: Arc<dyn WorkflowStore>,
    /// Durable workflow job queue.
    pub queue: Arc<dyn WorkflowQueue>,
    /// BaseModel record store.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Human-in-the-loop approval store.
    pub approval_store: Arc<ApprovalStore>,
    /// External/domain integration backend.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// JS sandbox runner (`ou-sandbox`).
    pub sandbox_runner: SandboxRunner,
    /// Optional custom HTTP bridge for JS sandbox `axios`.
    pub sandbox_http_bridge: Option<Arc<dyn HttpBridge>>,
    /// DNS resolver for HTTP/API components.
    pub dns_lookup: Arc<dyn DnsLookup>,
    /// JIT OAuth 2.0 token refresher.
    pub oauth_refresher: Arc<dyn OAuth2TokenRefresher>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`): a run of a
    /// workflow with a step that runs code or calls out. Nothing unless the server sets it
    /// ([`WorkflowEngine::with_trial_gate`]).
    pub trial_gate: Arc<dyn TrialFeatureGate>,
}

/// What a production [`WorkflowEngine`] is built from ([`WorkflowEngine::new`]): every part
/// that talks to the world, none with a default.
#[derive(Debug)]
pub struct WorkflowEngineParts {
    /// Engine limits and SSRF config.
    pub config: WorkflowEngineConfig,
    /// Workflow & log persistence store.
    pub store: Arc<dyn WorkflowStore>,
    /// Durable workflow job queue.
    pub queue: Arc<dyn WorkflowQueue>,
    /// BaseModel record store.
    pub model_store: Arc<dyn BaseModelStore>,
    /// Human-in-the-loop approval store.
    pub approval_store: Arc<ApprovalStore>,
    /// External/domain integration backend.
    pub integration_backend: Arc<dyn IntegrationBackend>,
    /// The OAuth 2.0 variables' token refresher.
    pub oauth_refresher: Arc<dyn OAuth2TokenRefresher>,
}

impl WorkflowEngine {
    /// The engine a server runs, on `parts`, with the built-in components, the JS sandbox
    /// and the system's DNS.
    pub fn new(parts: WorkflowEngineParts) -> Self {
        Self {
            config: parts.config,
            registry: Arc::new(ComponentRegistry::new()),
            store: parts.store,
            queue: parts.queue,
            model_store: parts.model_store,
            approval_store: parts.approval_store,
            integration_backend: parts.integration_backend,
            sandbox_runner: SandboxRunner::new(),
            sandbox_http_bridge: None,
            dns_lookup: default_dns_lookup(),
            oauth_refresher: parts.oauth_refresher,
            trial_gate: Arc::new(NothingHeldBack),
        }
    }

    /// The same engine, holding a trial without a card back from running a workflow with a
    /// step that runs code or calls out, as `gate` says (`ou_db_pg::trial_features`).
    #[must_use]
    pub fn with_trial_gate(mut self, gate: Arc<dyn TrialFeatureGate>) -> Self {
        self.trial_gate = gate;
        self
    }

    /// Creates an engine wired with in-memory defaults, for tests: its OAuth 2.0 refresher
    /// fails every request, and its integrations are recorded rather than made.
    #[cfg(any(test, feature = "testing"))]
    pub fn in_memory(store: Arc<dyn WorkflowStore>, queue: Arc<dyn WorkflowQueue>) -> Self {
        Self {
            config: WorkflowEngineConfig::default(),
            registry: Arc::new(ComponentRegistry::new()),
            store,
            queue,
            model_store: Arc::new(crate::components::InMemoryBaseModelStore::default()),
            approval_store: Arc::new(ApprovalStore::default()),
            integration_backend: Arc::new(crate::components::RecordingIntegrationBackend::default()),
            sandbox_runner: SandboxRunner::new(),
            sandbox_http_bridge: None,
            dns_lookup: default_dns_lookup(),
            oauth_refresher: Arc::new(NoopOAuth2Refresher),
            trial_gate: Arc::new(NothingHeldBack),
        }
    }

    /// Executes (or resumes) a workflow run according to `req` and persists the resulting
    /// `WorkflowLogRecord`.
    pub fn execute(
        &self,
        req: ExecuteWorkflowRequest,
    ) -> BoxFuture<'_, Result<WorkflowLogRecord, WorkflowError>> {
        Box::pin(async move {
            let mode = if req.is_dry_run {
                "dry_run"
            } else if req.is_test_run {
                "test_run"
            } else {
                "live"
            };
            let started = Instant::now();
            let mut cancelled = false;
            let ran = self.run_request(req, &mut cancelled).await;
            count_workflow_run(&ran, cancelled, mode, started);
            ran
        })
    }

    async fn run_request(
        &self,
        req: ExecuteWorkflowRequest,
        cancelled: &mut bool,
    ) -> Result<WorkflowLogRecord, WorkflowError> {
        let now = Utc::now();
        let started_instant = Instant::now();
        let workflow = self
            .store
            .get_workflow(&req.workflow_id)
            .await?
            .ok_or_else(|| WorkflowError::NotFound("Workflow not found".to_string()))?;

        // The cycle, depth and Run As rules, met again by a queued child.
        assert_run_may_start(&req, &workflow)?;

        let log_id = req
            .workflow_log_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let existing_log = self.store.get_log(&log_id).await?;

        // A resume job names a run that already started: a log that is no
        // longer Scheduled, where a fresh run names none or the one queued
        // for it. (Node's resume job says `isResume`; this queue's say it so.)
        let has_resume_state = req.resume_state.is_some()
            || existing_log
                .as_ref()
                .is_some_and(|log| log.resume_data.is_some());
        let started_log = existing_log
            .as_ref()
            .filter(|log| log.workflow_status != WorkflowStatus::Scheduled);
        let is_resume = has_resume_state || started_log.is_some();
        if let Some(log) = started_log
            .filter(|log| !has_resume_state && log.workflow_status != WorkflowStatus::Waiting)
        {
            // A stale resume job: the run went on without it, and is left be.
            return Ok(log.clone());
        }

        // An archived workflow never runs, and a waiting run of one turned
        // off is cancelled: the run's log says so, as Node's runner writes it.
        let was_test_run = existing_log
            .as_ref()
            .map_or(req.is_test_run, |log| log.is_test_run);
        let cancellation = if is_resume && !has_resume_state {
            Some(RESUME_STATE_NOT_FOUND_MESSAGE)
        } else if workflow.is_archived {
            Some(if is_resume {
                WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE
            } else {
                WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE
            })
        } else if is_resume && !workflow.is_enabled && !was_test_run {
            Some(WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE)
        } else {
            None
        }
        .map(str::to_string);
        // A workflow with a step that runs code or calls out is held back from a trial without
        // a card (`ou_db_pg::trial_features`) - saved before that was asked, or queued before
        // the card was removed. It does not start, and its log says what would let it.
        let cancellation = match cancellation {
            Some(message) => Some(message),
            None if self.trial_gate.holds_back()
                && workflow
                    .graph
                    .nodes
                    .iter()
                    .any(|node| workflow_component_calls_out(&node.component_id)) =>
            {
                let may_run = self
                    .trial_gate
                    .may_use(&workflow.project_id)
                    .await
                    .map_err(|err| WorkflowError::ServiceUnavailable(err.to_string()))?;
                (!may_run).then(|| TrialHeldBackFeature::Workflows.held_back_message())
            }
            None => None,
        };
        if let Some(message) = cancellation {
            *cancelled = true;
            // Node skips a scheduled run, which has no log, without writing one.
            let mut log = existing_log.ok_or_else(|| WorkflowError::BadData(message.clone()))?;
            log.logs = [log.logs.as_str(), message.as_str()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            log.workflow_status = WorkflowStatus::Error;
            log.updated_at = now;
            log.completed_at = Some(now);
            log.resume_data = None;
            log.resume_at = None;
            self.store.save_log(log.clone()).await?;
            return Ok(log);
        }
        // Only a person's test run starts a workflow that is turned off
        // (QueueWorkflow refuses everything else before a run exists).
        if !workflow.is_enabled && !req.is_test_run && !is_resume {
            return Err(WorkflowError::BadData(
                WORKFLOW_TURNED_OFF_MESSAGE.to_string(),
            ));
        }

        let timeout_ms = req
            .timeout_ms
            .unwrap_or(self.config.workflow_timeout_ms)
            .max(1);
        let deadline = started_instant + Duration::from_millis(timeout_ms);

        // Freshly read variables from DB (NEVER restored from `resumeData`!).
        let withhold_global = workflow.run_as.should_withhold_global_variables();
        let mut variables = self
            .store
            .list_variables(&workflow.project_id, &workflow.id)
            .await?;

        let mut storage = StorageMap::default();
        for var in &variables {
            if var.workflow_id.is_some() {
                storage.local_variables.insert(
                    var.name.clone(),
                    Value::String(var.effective_value().to_string()),
                );
            } else if !withhold_global {
                storage.global_variables.insert(
                    var.name.clone(),
                    Value::String(var.effective_value().to_string()),
                );
            }
        }

        let mut secrets = get_secret_workflow_variable_values(&variables);
        let mut sensitive_values = SensitiveValues::new();

        // Initialize or restore execution state.
        let mut pending_stack: VecDeque<String> = VecDeque::new();
        let mut executed_components: HashSet<String> = HashSet::new();
        let mut unhandled_step_failures: Vec<UnhandledStepFailure> = Vec::new();
        let mut reenter_node_id: Option<String> = None;
        let mut raw_logs: Vec<String> = existing_log
            .as_ref()
            .filter(|l| !l.logs.is_empty())
            .map(|l| vec![l.logs.clone()])
            .unwrap_or_default();
        if req.is_dry_run && !is_resume {
            raw_logs.push(DRY_RUN_STARTED_LINE.to_string());
        }
        let mut step_trace: Vec<WorkflowStepTraceEntry> = existing_log
            .as_ref()
            .map(|l| l.step_trace.clone())
            .unwrap_or_default();

        // Determine resume state from request or persisted WorkflowLog.
        // What the state does not hold is empty, as Node reads it
        // (`persisted["pendingStack"] || []`): a run resumes from what is there.
        let effective_resume = req.resume_state.clone().or_else(|| {
            existing_log
                .as_ref()
                .and_then(|l| l.resume_data.clone())
                .map(|v| serde_json::from_value::<ResumeState>(v).unwrap_or_default())
        });

        let mut log_record = WorkflowLogRecord {
            id: log_id.clone(),
            project_id: workflow.project_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_status: WorkflowStatus::Running,
            logs: String::new(),
            step_trace: Vec::new(),
            trigger_values: existing_log
                .as_ref()
                .map_or_else(|| kept_trigger_values(&req), |l| l.trigger_values.clone()),
            resume_data: None,
            resume_at: None,
            created_at: existing_log.as_ref().map_or(now, |l| l.created_at),
            // Preserve original `started_at` across sleep/approval resumes!
            started_at: existing_log
                .as_ref()
                .and_then(|l| l.started_at)
                .or(Some(now)),
            // Stamp fresh `updated_at` when transitioning into `Running`.
            updated_at: now,
            completed_at: None,
            started_by_user_id: req.started_by_user_id.clone().or_else(|| {
                existing_log
                    .as_ref()
                    .and_then(|l| l.started_by_user_id.clone())
            }),
            run_as: workflow.run_as.clone(),
            is_test_run: req.is_test_run,
            is_dry_run: req.is_dry_run,
        };
        self.store.save_log(log_record.clone()).await?;

        // Every step with its component (Node's `makeRunStack`): a step whose
        // component is unknown stops the run before any step runs.
        let steps: HashMap<&str, (&WorkflowNode, &ComponentDescriptor)> = workflow
            .graph
            .nodes
            .iter()
            .filter_map(|node| {
                let desc = self.registry.get(&node.component_id)?;
                Some((node.id.as_str(), (node, desc)))
            })
            .collect();
        let unknown_step = workflow
            .graph
            .nodes
            .iter()
            .find(|node| !steps.contains_key(node.id.as_str()));
        let mut final_status = WorkflowStatus::Success;

        if let Some(node) = unknown_step {
            raw_logs.push(format!("Metadata not found for {}", node.component_id));
            final_status = WorkflowStatus::Error;
        } else if let Some(resume) = effective_resume {
            pending_stack = resume.pending_stack;
            executed_components = resume.executed_components.into_iter().collect();
            for (node_id, rv) in resume.component_return_values {
                // What the steps before the Sleep marked sensitive stays so,
                // by each step's own component.
                if let Some(&(_, desc)) = steps.get(node_id.as_str()) {
                    let sens_ids: Vec<&str> = desc
                        .sensitive_return_value_ids
                        .iter()
                        .map(String::as_str)
                        .collect();
                    sensitive_values.carry(&rv, &sens_ids);
                }
                storage.components.insert(node_id, rv);
            }
            unhandled_step_failures = resume.unhandled_step_failures;
            reenter_node_id = resume.reenter_node_id;
        } else {
            if let Some(ref only_node_id) = req.run_only_component_id {
                if steps.contains_key(only_node_id.as_str()) {
                    pending_stack.push_back(only_node_id.clone());
                } else {
                    raw_logs.push(format!(
                        "Cannot run step {only_node_id}: there is no step with that id in this workflow."
                    ));
                    final_status = WorkflowStatus::Error;
                }
            } else if let Some(trigger) = workflow.graph.trigger_node() {
                pending_stack.push_back(trigger.id.clone());
            } else {
                // A run starts at its trigger; without one, nothing runs.
                raw_logs.push(NO_STEPS_TO_RUN_MESSAGE.to_string());
                final_status = WorkflowStatus::Error;
            }
            if !pending_stack.is_empty() {
                // Outputs of earlier steps pinned for this run (`pinnedStepOutputs`),
                // whether it tests one step or all: only objects, as Node takes them.
                let mut pinned = Vec::new();
                for (k, v) in &req.pinned_step_outputs {
                    if v.is_object() {
                        storage.components.insert(k.clone(), v.clone());
                        pinned.push(k.as_str());
                    }
                }
                if !pinned.is_empty() {
                    raw_logs.push(format!(
                        "Using pinned upstream outputs for steps: {}.",
                        pinned.join(", ")
                    ));
                }
            }
        }

        let mut next_call_chain = req.call_chain.clone();
        next_call_chain.push(workflow.id.clone());
        let child_invoker: Arc<dyn ChildWorkflowInvoker> = Arc::new(EngineChildInvoker {
            parent_project_id: workflow.project_id.clone(),
            caller_run_as: workflow.run_as.clone(),
            call_chain: next_call_chain,
            store: Arc::clone(&self.store),
            queue: Arc::clone(&self.queue),
        });

        // Resolve Run-As authority grant (`WorkflowRunAsAuthority.resolveForRun`) so workflows
        // acting as Project Owner or a Custom Role carry a verified grant into every step.
        let resolved_grant = match self.store.resolve_run_as_grant(&workflow).await {
            Ok(grant) => grant,
            Err(err) => {
                raw_logs.push(err.to_string());
                let all_redaction_texts = combine_redaction_texts(&secrets, &sensitive_values);
                let joined_logs = raw_logs.join("\n");
                let redacted_logs = redact_secrets_from_string(&joined_logs, &all_redaction_texts);
                let capped_logs = cap_workflow_logs_text(&redacted_logs, self.config.max_log_chars);
                let finished_now = Utc::now();
                log_record.workflow_status = WorkflowStatus::Error;
                log_record.logs = capped_logs;
                log_record.step_trace = step_trace;
                log_record.updated_at = finished_now;
                log_record.resume_data = None;
                log_record.resume_at = None;
                log_record.completed_at = Some(finished_now);
                self.store.save_log(log_record.clone()).await?;
                return Ok(log_record);
            }
        };

        let principal = RunPrincipal {
            project_id: workflow.project_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_name: Some(workflow.name.clone()),
            run_as: workflow.run_as.clone(),
            grant: Some(resolved_grant),
            ..RunPrincipal::default()
        };

        let mut suspended = false;

        // Main FIFO BFS DAG loop
        while let Some(node_id) = pending_stack.pop_front() {
            // Global deadline check BEFORE every step.
            if Instant::now() >= deadline {
                raw_logs.extend(timed_out_lines(timeout_ms));
                final_status = WorkflowStatus::Timeout;
                break;
            }

            // Strict cycle detection (allowing a single designated `RequestApproval` re-entry).
            let is_reentry = reenter_node_id.as_deref() == Some(node_id.as_str());
            if is_reentry {
                reenter_node_id = None;
            } else if executed_components.contains(&node_id) {
                raw_logs.push(format!("Cyclic Workflow Detected. Cannot execute {node_id} when it has already been executed."));
                final_status = WorkflowStatus::Error;
                break;
            }

            let Some(&(node, desc)) = steps.get(node_id.as_str()) else {
                raw_logs.push(format!("Component with ID {node_id} not found."));
                final_status = WorkflowStatus::Error;
                break;
            };

            let configured_args = &node.arguments;

            // JIT OAuth 2.0 variable refresh before step interpolation: the
            // variables the step's own arguments name, not a trigger's payload.
            let refreshed = match refresh_referenced_oauth_variables(
                &node.arguments,
                &mut variables,
                &mut storage,
                withhold_global,
                self.oauth_refresher.as_ref(),
                now,
                deadline,
            )
            .await
            {
                Ok(refreshed) => refreshed,
                Err(err) => {
                    raw_logs.push(err.to_string());
                    final_status = WorkflowStatus::Error;
                    break;
                }
            };
            raw_logs.extend(refreshed.logs);
            if !refreshed.new_secrets.is_empty() {
                let mut combined = secrets;
                combined.extend(refreshed.new_secrets);
                secrets = get_secret_values_for_redaction(combined.iter().map(String::as_str));
            }

            // Single-pass template interpolation (with JSONValueSlots for JSON/Query/Select args).
            let storage_obj = storage.to_json_object();
            let mut resolved_args = Map::new();
            let mut empty_opts = EmptyValueOptions::default();
            let mut unreadable_argument = None;
            // What is noticed about the step as its settings are filled in, kept for its
            // trace entry (`currentStepWarnings`).
            let mut step_warnings: Vec<WorkflowStepTraceWarning> = Vec::new();
            for (arg_id, raw_val) in configured_args {
                let is_json_arg = desc.json_argument_ids.iter().any(|id| id == arg_id);
                let rendered = TemplateEngine::render_value(
                    &storage_obj,
                    raw_val,
                    is_json_arg,
                    Some(&mut empty_opts),
                );
                // `logUnresolvedReferences`: a reference that went in and came out unchanged
                // was left as literal text, which the run says out loud - in its log and on
                // the step - and which fails the step when the run asked for that.
                let filled = match &rendered {
                    Ok(value) => value.clone(),
                    Err(unreadable) => Value::String(unreadable.text.clone()),
                };
                let unresolved = unresolved_references(raw_val, &filled);
                if !unresolved.is_empty() {
                    let message = unresolved_references_message(&unresolved, arg_id);
                    raw_logs.push(format!("Warning: {message}"));
                    step_warnings.push(WorkflowStepTraceWarning {
                        message: message.clone(),
                        argument_id: Some(arg_id.clone()),
                        unresolved_references: unresolved,
                    });
                    if req.fail_on_unresolved_references {
                        unreadable_argument = Some(message);
                        break;
                    }
                }
                match rendered {
                    Ok(interpolated) => {
                        resolved_args.insert(arg_id.clone(), interpolated);
                    }
                    Err(unreadable) => {
                        let is_sensitive =
                            desc.sensitive_argument_ids.iter().any(|id| id == arg_id);
                        unreadable_argument = Some(unreadable_argument_message(
                            arg_id,
                            is_sensitive,
                            &unreadable,
                        ));
                        break;
                    }
                }
            }
            // An argument that cannot be read stops the run before its step
            // starts; the trace ends on that step, which failed (Node's
            // getComponentArguments and the recordStep before its rethrow).
            if let Some(message) = unreadable_argument {
                let all_redaction_texts = combine_redaction_texts(&secrets, &sensitive_values);
                step_trace.push(WorkflowStepTraceEntry {
                    node_id: node.id.clone(),
                    component_id: node.component_id.clone(),
                    status: "Error".to_string(),
                    execute_port: String::new(),
                    arguments: json!({}),
                    return_values: json!({}),
                    warnings: redact_warnings(&step_warnings, &all_redaction_texts),
                    error_message: Some(redact_secrets_from_string(&message, &all_redaction_texts)),
                    finished_at: Utc::now(),
                });
                raw_logs.push(message);
                final_status = WorkflowStatus::Error;
                break;
            }
            // A trigger's values are handed to it as they came, over its own
            // arguments: they are never read as templates (as in Node).
            if node.is_trigger {
                if let Value::Object(trigger_map) = &req.data {
                    for (k, v) in trigger_map {
                        resolved_args.insert(k.clone(), v.clone());
                    }
                }
            }

            let remaining_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u64;
            let mut step_logs = Vec::new();
            let sens_arg_ids: Vec<&str> = desc
                .sensitive_argument_ids
                .iter()
                .map(String::as_str)
                .collect();

            // A dry run runs the steps without side effects; any other step is
            // not run, and the run says what it would have done and goes on
            // (Node's `simulateDryRunComponent`).
            let outcome_res = if req.is_dry_run && !desc.is_dry_run_executable {
                let summary = format!("[Dry run] Would execute {} ({})", desc.title, node.id);
                step_logs.push(format!(
                    "{summary} — skipped external side effect in dry-run mode."
                ));
                Ok(crate::components::ComponentRunOutcome::ok(
                    dry_run_port(desc),
                    json!({
                        "dryRun": true,
                        "simulatedMessage": summary,
                        "resolvedArguments": redact_sensitive_fields(
                            &Value::Object(resolved_args.clone()),
                            &sens_arg_ids,
                        ),
                    }),
                ))
            } else {
                let mut run_ctx = ComponentRunContext {
                    project_id: &workflow.project_id,
                    workflow_id: &workflow.id,
                    workflow_name: Some(&workflow.name),
                    workflow_log_id: &log_id,
                    node_id: &node.id,
                    is_resume,
                    started_by_user_id: log_record.started_by_user_id.as_deref(),
                    remaining_workflow_ms: remaining_ms,
                    script_timeout_ms: self.config.script_timeout_ms,
                    now: Utc::now(),
                    ssrf_policy: &self.config.ssrf_policy,
                    dns_lookup: Arc::clone(&self.dns_lookup),
                    sandbox_http_bridge: self.sandbox_http_bridge.clone(),
                    sandbox_runner: &self.sandbox_runner,
                    principal: &principal,
                    model_store: Arc::clone(&self.model_store),
                    approval_store: Arc::clone(&self.approval_store),
                    integration_backend: Arc::clone(&self.integration_backend),
                    child_invoker: Arc::clone(&child_invoker),
                    logs: &mut step_logs,
                };
                let component_started = Instant::now();
                let ran = self
                    .registry
                    .execute(&node.component_id, &resolved_args, &mut run_ctx)
                    .await;
                count_workflow_component(&node.component_id, &ran, component_started);
                ran
            };

            // Global deadline check AFTER every step.
            if Instant::now() >= deadline {
                raw_logs.extend(step_logs);
                raw_logs.extend(timed_out_lines(timeout_ms));
                final_status = WorkflowStatus::Timeout;
                break;
            }

            match outcome_res {
                Ok(outcome) => {
                    raw_logs.extend(step_logs);

                    // Carry any sensitive outputs produced by this step for downstream redaction!
                    let sens_ret_ids: Vec<&str> = desc
                        .sensitive_return_value_ids
                        .iter()
                        .map(String::as_str)
                        .collect();
                    sensitive_values.carry(&outcome.return_values, &sens_ret_ids);

                    let all_redaction_texts = combine_redaction_texts(&secrets, &sensitive_values);

                    let redacted_args = redact_secrets_from_json(
                        &sensitive_values.redact_carried_values(&redact_sensitive_fields(
                            &Value::Object(resolved_args),
                            &sens_arg_ids,
                        )),
                        &all_redaction_texts,
                    );
                    let redacted_rv = redact_secrets_from_json(
                        &sensitive_values.redact_carried_values(&redact_sensitive_fields(
                            &outcome.return_values,
                            &sens_ret_ids,
                        )),
                        &all_redaction_texts,
                    );

                    // RequestApproval waits to run this step again; any other
                    // step is done, and the run goes on along its port.
                    if outcome.reenter_current_component_on_resume
                        && outcome.suspend_for_ms.is_some()
                    {
                        pending_stack.push_front(node_id.clone());
                        reenter_node_id = Some(node_id.clone());
                    } else {
                        executed_components.insert(node_id.clone());
                        storage
                            .components
                            .insert(node_id.clone(), outcome.return_values.clone());
                        // A test of one step runs nothing after it (Node takes its
                        // ports away), so a failure there is not handled.
                        let effective_port = if node.is_trigger && node.component_id == "manual" {
                            if !workflow
                                .graph
                                .outgoing_targets(&node_id, "success")
                                .is_empty()
                            {
                                "success".to_string()
                            } else {
                                outcome.execute_port.clone()
                            }
                        } else if node.is_trigger && node.component_id == "schedule" {
                            if !workflow
                                .graph
                                .outgoing_targets(&node_id, "execute")
                                .is_empty()
                            {
                                "execute".to_string()
                            } else {
                                outcome.execute_port.clone()
                            }
                        } else {
                            outcome.execute_port.clone()
                        };
                        let targets = if req.run_only_component_id.is_some() {
                            Vec::new()
                        } else {
                            workflow.graph.outgoing_targets(&node_id, &effective_port)
                        };
                        if effective_port == "error" && targets.is_empty() {
                            // Unhandled error port: record failure, continue draining unrelated pending branches!
                            unhandled_step_failures.push(UnhandledStepFailure {
                                node_id: node.id.clone(),
                                component_id: node.component_id.clone(),
                                title: desc.title.clone(),
                            });
                        } else {
                            queue_steps(&mut pending_stack, targets);
                        }
                    }

                    // A step that sleeps suspends the run only when something is
                    // left to run after it, as in Node.
                    if let Some(suspend_ms) =
                        outcome.suspend_for_ms.filter(|_| !pending_stack.is_empty())
                    {
                        raw_logs.push(format!(
                            "Workflow suspended for {suspend_ms}ms. It will resume automatically."
                        ));
                        // Build durable ResumeState — NEVER contains variables, secrets, or OAuth tokens!
                        let resume_state = ResumeState {
                            pending_stack: pending_stack.clone(),
                            executed_components: executed_components.iter().cloned().collect(),
                            component_return_values: storage.components.clone(),
                            unhandled_step_failures: unhandled_step_failures.clone(),
                            reenter_node_id: reenter_node_id.clone(),
                        };
                        let resume_json =
                            match resume_state.to_bounded_json(self.config.max_resume_data_bytes) {
                                Ok(j) => j,
                                Err(err) => {
                                    raw_logs.push(err.to_string());
                                    final_status = WorkflowStatus::Error;
                                    break;
                                }
                            };

                        step_trace.push(WorkflowStepTraceEntry {
                            node_id: node.id.clone(),
                            component_id: node.component_id.clone(),
                            status: "Waiting".to_string(),
                            execute_port: outcome.execute_port.clone(),
                            arguments: redacted_args,
                            return_values: redacted_rv,
                            warnings: step_warnings_with_empty_values(
                                &step_warnings,
                                &empty_opts.recorded_empty_paths,
                                &all_redaction_texts,
                            ),
                            error_message: None,
                            finished_at: Utc::now(),
                        });

                        let resume_at =
                            Utc::now() + chrono::Duration::milliseconds(suspend_ms as i64);
                        let joined_logs = raw_logs.join("\n");
                        let redacted_logs =
                            redact_secrets_from_string(&joined_logs, &all_redaction_texts);
                        let capped_logs =
                            cap_workflow_logs_text(&redacted_logs, self.config.max_log_chars);
                        let suspended_now = Utc::now();
                        log_record.workflow_status = WorkflowStatus::Waiting;
                        log_record.logs = capped_logs;
                        log_record.step_trace = step_trace.clone();
                        log_record.resume_data = Some(resume_json);
                        log_record.resume_at = Some(resume_at);
                        log_record.updated_at = suspended_now;
                        final_status = WorkflowStatus::Waiting;
                        suspended = true;

                        // Persist `Waiting` + `resumeData` BEFORE enqueuing the wakeup job so a
                        // fast worker can never claim the resume job before the row is committed.
                        self.store.save_log(log_record.clone()).await?;

                        self.queue
                            .enqueue(QueuedWorkflowJob {
                                request: ExecuteWorkflowRequest {
                                    workflow_id: workflow.id.clone(),
                                    workflow_log_id: Some(log_id.clone()),
                                    data: log_record.trigger_values.clone(),
                                    is_test_run: req.is_test_run,
                                    is_dry_run: req.is_dry_run,
                                    call_chain: req.call_chain.clone(),
                                    run_only_component_id: None,
                                    pinned_step_outputs: BTreeMap::new(),
                                    resume_state: None,
                                    started_by_user_id: log_record.started_by_user_id.clone(),
                                    caller_run_as: req.caller_run_as.clone(),
                                    timeout_ms: req.timeout_ms,
                                    // Node's resume job carries no failOnUnresolvedReferences
                                    // (`addResumeJobToQueue`): the steps after a wait warn.
                                    fail_on_unresolved_references: false,
                                },
                                delay_ms: suspend_ms,
                                idempotency_key: Some(format!(
                                    "resume-{log_id}-{}",
                                    Utc::now().timestamp_millis()
                                )),
                            })
                            .await?;
                        break;
                    }

                    let step_status = if req.is_dry_run && !desc.is_dry_run_executable {
                        "DryRunSimulated"
                    } else if outcome.execute_port == "error" {
                        "Error"
                    } else {
                        "Success"
                    };

                    let error_msg = outcome
                        .return_values
                        .get("error")
                        .and_then(Value::as_str)
                        .map(|m| redact_secrets_from_string(m, &all_redaction_texts));

                    step_trace.push(WorkflowStepTraceEntry {
                        node_id: node.id.clone(),
                        component_id: node.component_id.clone(),
                        status: step_status.to_string(),
                        execute_port: outcome.execute_port.clone(),
                        arguments: redacted_args,
                        return_values: redacted_rv,
                        warnings: step_warnings_with_empty_values(
                            &step_warnings,
                            &empty_opts.recorded_empty_paths,
                            &all_redaction_texts,
                        ),
                        error_message: error_msg.clone(),
                        finished_at: Utc::now(),
                    });
                }
                Err(err) => {
                    raw_logs.extend(step_logs);
                    let all_redaction_texts = combine_redaction_texts(&secrets, &sensitive_values);
                    let redacted_err =
                        redact_secrets_from_string(&err.to_string(), &all_redaction_texts);
                    raw_logs.push(format!("Step '{}' failed: {redacted_err}", node.id));
                    step_trace.push(WorkflowStepTraceEntry {
                        node_id: node.id.clone(),
                        component_id: node.component_id.clone(),
                        status: "Error".to_string(),
                        execute_port: "error".to_string(),
                        arguments: redact_secrets_from_json(
                            &Value::Object(resolved_args),
                            &all_redaction_texts,
                        ),
                        return_values: json!({ "error": redacted_err }),
                        warnings: redact_warnings(&step_warnings, &all_redaction_texts),
                        error_message: Some(redacted_err),
                        finished_at: Utc::now(),
                    });
                    final_status = match err {
                        WorkflowError::Timeout(_) => WorkflowStatus::Timeout,
                        _ => WorkflowStatus::Error,
                    };
                    break;
                }
            }
        }

        // If any branch hit an unhandled error port while draining, mark overall run as Error!
        if !suspended
            && final_status == WorkflowStatus::Success
            && !unhandled_step_failures.is_empty()
        {
            raw_logs.push(UnhandledStepFailure::log_line(&unhandled_step_failures));
            final_status = WorkflowStatus::Error;
        }

        if suspended {
            return Ok(log_record);
        }

        // Apply final redaction + 512 KiB head+tail truncation across all logs and traces.
        let all_redaction_texts = combine_redaction_texts(&secrets, &sensitive_values);
        let joined_logs = raw_logs.join("\n");
        let redacted_logs = redact_secrets_from_string(&joined_logs, &all_redaction_texts);
        let capped_logs = cap_workflow_logs_text(&redacted_logs, self.config.max_log_chars);

        let finished_now = Utc::now();
        log_record.workflow_status = final_status;
        log_record.logs = capped_logs;
        log_record.step_trace = step_trace;
        log_record.updated_at = finished_now;
        log_record.resume_data = None;
        log_record.resume_at = None;
        log_record.completed_at = Some(finished_now);

        self.store.save_log(log_record.clone()).await?;
        Ok(log_record)
    }

    /// Records a person's decision on an approval request
    /// (`WorkflowApprovalStore.recordDecision`) and, once the request is
    /// decided, queues its run to resume at once, as the resumer Node's
    /// workflow service registers does. As there, a resume that cannot be
    /// queued is logged, not returned: the decision stands, and the run
    /// resumes when its wait ends.
    pub fn decide_approval<'a>(
        &'a self,
        decision: ApprovalDecision<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ApprovalRecord, WorkflowError>> + Send + 'a>> {
        Box::pin(self.record_approval_decision(decision))
    }

    async fn record_approval_decision(
        &self,
        decision: ApprovalDecision<'_>,
    ) -> Result<ApprovalRecord, WorkflowError> {
        let now = Utc::now();
        let record = self.approval_store.record_decision(&decision, now).await?;
        if matches!(
            record.status,
            ApprovalStatus::Approved | ApprovalStatus::Dismissed
        ) {
            if let Err(err) = self.queue_approval_resume(&record, now).await {
                let log_id = &record.workflow_log_id;
                tracing::error!("Could not queue the resume of workflow log {log_id}: {err}");
            }
        }
        Ok(record)
    }

    /// `QueueWorkflow.addResumeJobToQueue`, with the run's own test-run flag
    /// (Node's resumed run reads it from its log).
    async fn queue_approval_resume(
        &self,
        record: &ApprovalRecord,
        now: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let log = self.store.get_log(&record.workflow_log_id).await?;
        let status = match record.status {
            ApprovalStatus::Dismissed => "dismissed",
            _ => "approved",
        };
        self.queue
            .enqueue(QueuedWorkflowJob {
                request: ExecuteWorkflowRequest {
                    workflow_id: record.workflow_id.clone(),
                    workflow_log_id: Some(record.workflow_log_id.clone()),
                    data: json!({}),
                    is_test_run: log.is_some_and(|log| log.is_test_run),
                    is_dry_run: false,
                    call_chain: Vec::new(),
                    run_only_component_id: None,
                    pinned_step_outputs: BTreeMap::new(),
                    resume_state: None,
                    started_by_user_id: None,
                    caller_run_as: None,
                    timeout_ms: None,
                    fail_on_unresolved_references: false,
                },
                delay_ms: 0,
                idempotency_key: Some(format!(
                    "{}-resume-approval-{status}-{}",
                    record.workflow_log_id,
                    now.timestamp_millis()
                )),
            })
            .await
    }
}

/// Queues the steps a port leads to, each once: a step already waiting in
/// the queue is not added again, as Node's run does.
fn queue_steps(pending: &mut VecDeque<String>, targets: Vec<String>) {
    for target in targets {
        if !pending.contains(&target) {
            pending.push_back(target);
        }
    }
}

/// The most of what a run started with that its log keeps, in UTF-16 units of
/// its JSON (`MAX_TRIGGER_VALUES_LENGTH`).
pub const MAX_TRIGGER_VALUES_LENGTH: usize = 1024 * 1024;

/// What a run's log keeps of what the run started with, to run it again
/// (Node's `getRunAgainColumns`): nothing for a test of one step, or for
/// values whose JSON is longer than `MAX_TRIGGER_VALUES_LENGTH`.
fn kept_trigger_values(req: &ExecuteWorkflowRequest) -> Value {
    if req.run_only_component_id.is_some() {
        return Value::Null;
    }
    // `returnValues || {}`
    let values = if crate::js::is_truthy(&req.data) {
        req.data.clone()
    } else {
        json!({})
    };
    if crate::js::utf16_len(&crate::js::json_stringify(&values)) > MAX_TRIGGER_VALUES_LENGTH {
        Value::Null
    } else {
        values
    }
}

/// The port a step a dry run skips leaves by: its Success or Out port, else
/// its first port that is not Error (Node's `simulateDryRunComponent`). Every
/// component has such a port, so a skipped step always goes on.
fn dry_run_port(desc: &ComponentDescriptor) -> &str {
    desc.out_ports
        .iter()
        .find(|port| *port == "success" || *port == "out")
        .or_else(|| desc.out_ports.iter().find(|port| *port != "error"))
        .map_or("out", String::as_str)
}

/// What Node's run logs when its time runs out: the TimeoutException's
/// message, then "Workflow Timed out.".
fn timed_out_lines(timeout_ms: u64) -> [String; 2] {
    [
        format!("Workflow execution time was more than {timeout_ms}ms and workflow timed-out."),
        "Workflow Timed out.".to_string(),
    ]
}

/// Why a JSON, Query or Select argument stopped the run, in Node's words: a
/// sensitive one without its text.
/// What the run says about references in setting `arg_id` that were left as
/// literal text (`logUnresolvedReferences`'s warning). The setting is named by
/// its id: this server has no component catalogue to read its title from.
fn unresolved_references_message(unresolved: &[String], arg_id: &str) -> String {
    format!(
        "{} in \"{arg_id}\" did not resolve to anything and was left as literal text. Check the step id and the return value name.",
        unresolved.join(", ")
    )
}

/// `redactTraceWarning`, of each warning: its sentence and its references with
/// the run's secrets taken out.
fn redact_warnings(
    warnings: &[WorkflowStepTraceWarning],
    redaction_texts: &[String],
) -> Vec<WorkflowStepTraceWarning> {
    warnings
        .iter()
        .map(|warning| WorkflowStepTraceWarning {
            message: redact_secrets_from_string(&warning.message, redaction_texts),
            argument_id: warning.argument_id.clone(),
            unresolved_references: warning
                .unresolved_references
                .iter()
                .map(|reference| redact_secrets_from_string(reference, redaction_texts))
                .collect(),
        })
        .collect()
}

/// A step's warnings for its trace entry: what was noticed as its settings were
/// filled in, then each value that came through empty.
fn step_warnings_with_empty_values(
    warnings: &[WorkflowStepTraceWarning],
    empty_paths: &[String],
    redaction_texts: &[String],
) -> Vec<WorkflowStepTraceWarning> {
    let mut all = redact_warnings(warnings, redaction_texts);
    all.extend(empty_paths.iter().map(|path| {
        WorkflowStepTraceWarning::saying(redact_secrets_from_string(
            &format!("Empty value: {path}"),
            redaction_texts,
        ))
    }));
    all
}

fn unreadable_argument_message(
    arg_id: &str,
    is_sensitive: bool,
    unreadable: &UnreadableJsonArgument,
) -> String {
    if is_sensitive {
        return format!(
            "Invalid JSON provided for sensitive argument {arg_id}. The value has been redacted."
        );
    }
    format!(
        "Invalid JSON provided for argument {arg_id}. JSON parse error: {}. JSON: {}",
        unreadable.reason, unreadable.text
    )
}

/// A workflow run counted in OneUptime's own metrics, as Node's `RunWorkflow` counted each
/// (`recordWorkflowRunMetric`): by `outcome` (`success`, `error`, `timeout`, `suspended` while it
/// waits, `cancelled` for a run that did not go on) and `mode` (`live`, `dry_run`, `test_run`).
fn count_workflow_run(
    ran: &Result<WorkflowLogRecord, WorkflowError>,
    cancelled: bool,
    mode: &str,
    started: Instant,
) {
    let outcome = match ran {
        Ok(_) if cancelled => "cancelled",
        Ok(log) => match log.workflow_status {
            WorkflowStatus::Success => "success",
            WorkflowStatus::Error => "error",
            WorkflowStatus::Timeout => "timeout",
            WorkflowStatus::Waiting => "suspended",
            WorkflowStatus::Scheduled
            | WorkflowStatus::Running
            | WorkflowStatus::WorkflowCountExceeded
            | WorkflowStatus::NotScheduled => "cancelled",
        },
        Err(_) => "error",
    };
    automation::record(
        &automation::WORKFLOW_RUN_COUNT,
        &automation::WORKFLOW_RUN_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[("outcome", outcome), ("mode", mode)],
    );
}

/// A component run counted in OneUptime's own metrics (`recordWorkflowComponentMetric`): by its
/// id, as Node cut it, and `outcome`: `error` when it failed or went out of its error port.
fn count_workflow_component<E>(
    component_id: &str,
    ran: &Result<crate::components::ComponentRunOutcome, E>,
    started: Instant,
) {
    let outcome = match ran {
        Ok(outcome) if outcome.execute_port != "error" => "success",
        _ => "error",
    };
    let component = automation::bounded_name(component_id);
    automation::record(
        &automation::WORKFLOW_COMPONENT_COUNT,
        &automation::WORKFLOW_COMPONENT_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[
            ("workflow.component.id", component.as_str()),
            ("outcome", outcome),
        ],
    );
}

/// Node's refusal of a step whose component it does not have.
pub(crate) fn unknown_component_message(component_id: &str) -> String {
    format!("Component {component_id} not found")
}

fn combine_redaction_texts(secrets: &[String], sensitive: &SensitiveValues) -> Vec<String> {
    let mut all: Vec<String> = secrets.to_vec();
    all.extend(sensitive.texts());
    get_secret_values_for_redaction(all.iter().map(String::as_str))
}

// ============================================================================
// `Workflow:TimeoutJobs` Cursor-Paginated Stuck/Zombie Sweeper
// ============================================================================

/// Summary returned by one sweep of [`TimeoutJobsSweeper`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeoutSweepReport {
    /// Count of `Scheduled` runs timed out (`createdAt < now - 5m`).
    pub scheduled_timed_out: usize,
    /// Count of `Waiting` runs timed out (`resumeAt < now - 10m`).
    pub waiting_timed_out: usize,
    /// Count of `Running` zombie runs timed out (`updatedAt < now - max(2*timeout, 10m)`).
    pub running_timed_out: usize,
}

/// Cursor-paginated sweeper implementing `Workflow:TimeoutJobs` (batch 500, atomic
/// conditional updates without selecting `logs` TEXT blobs).
#[derive(Debug, Clone)]
pub struct TimeoutJobsSweeper {
    /// Configured `WorkflowTimeoutInMs` (default 120s).
    pub workflow_timeout_ms: u64,
    /// Batch size per cursor page (default 500).
    pub batch_size: usize,
    /// Grace seconds for `Scheduled` runs (default 5m).
    pub scheduled_grace_secs: i64,
    /// Grace seconds past `resumeAt` for `Waiting` runs (default 10m).
    pub waiting_grace_secs: i64,
}

impl Default for TimeoutJobsSweeper {
    fn default() -> Self {
        Self {
            workflow_timeout_ms: DEFAULT_WORKFLOW_TIMEOUT_MS,
            batch_size: TIMEOUT_SWEEPER_BATCH_SIZE,
            scheduled_grace_secs: SCHEDULED_TIMEOUT_SECS,
            waiting_grace_secs: WAITING_TIMEOUT_SECS,
        }
    }
}

impl TimeoutJobsSweeper {
    /// Runs one full cursor-paginated sweep across `Scheduled`, `Waiting`, and `Running`.
    pub fn run_once<'a>(
        &'a self,
        store: &'a dyn WorkflowStore,
        now: DateTime<Utc>,
    ) -> BoxFuture<'a, Result<TimeoutSweepReport, WorkflowError>> {
        Box::pin(self.sweep(store, now))
    }

    async fn sweep(
        &self,
        store: &dyn WorkflowStore,
        now: DateTime<Utc>,
    ) -> Result<TimeoutSweepReport, WorkflowError> {
        let mut report = TimeoutSweepReport::default();

        // 1. Scheduled > 5m past createdAt
        let scheduled_cutoff = now - chrono::Duration::seconds(self.scheduled_grace_secs);
        report.scheduled_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Scheduled,
                scheduled_cutoff,
                false,
                "Workflow was not picked up by the runner and has timed out.",
                now,
            )
            .await?;

        // 2. Waiting > 10m past resumeAt (clears resume state)
        let waiting_cutoff = now - chrono::Duration::seconds(self.waiting_grace_secs);
        report.waiting_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Waiting,
                waiting_cutoff,
                true,
                "Workflow was waiting to resume but the resume job was not picked up in time. Marking as failed.",
                now,
            )
            .await?;

        // 3. Running > max(2 * WorkflowTimeoutInMs, 10m) past updatedAt (NEVER startedAt!)
        let running_stale_ms = running_workflow_stale_threshold_ms(self.workflow_timeout_ms);
        let running_cutoff = now - chrono::Duration::milliseconds(running_stale_ms as i64);
        report.running_timed_out = self
            .sweep_status(
                store,
                WorkflowStatus::Running,
                running_cutoff,
                true,
                "Workflow execution timed out because the worker stopped before completing it.",
                now,
            )
            .await?;

        Ok(report)
    }

    async fn sweep_status(
        &self,
        store: &dyn WorkflowStore,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        clear_resume_state: bool,
        log_line: &str,
        now: DateTime<Utc>,
    ) -> Result<usize, WorkflowError> {
        let mut count = 0usize;
        let mut cursor: Option<String> = None;
        let page_size = self.batch_size.max(1);

        loop {
            let ids = store
                .find_stuck_log_ids(status, cutoff, cursor.as_deref(), page_size)
                .await?;
            if ids.is_empty() {
                break;
            }
            let page_len = ids.len();
            let last_id = ids.last().cloned();
            for id in ids {
                if store
                    .mark_timed_out_atomic(&id, status, log_line, clear_resume_state, now)
                    .await?
                {
                    count += 1;
                }
            }
            if page_len < page_size {
                break;
            }
            cursor = last_id;
        }
        Ok(count)
    }
}
