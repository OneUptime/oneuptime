//! Step-by-step DAG execution (`WorkflowEngine::run_request`) and redaction/trace helpers.

use crate::child_workflow::{assert_run_may_start, EngineChildInvoker};
use crate::components::{
    ChildWorkflowInvoker, ComponentDescriptor, ComponentRunContext, ComponentRunOutcome,
};
use crate::engine::run_job::RunDue;
use crate::engine::{
    count_workflow_component, kept_trigger_values, QueuedWorkflowJob, RunJob, WorkflowEngine,
    DRY_RUN_STARTED_LINE, NO_STEPS_TO_RUN_MESSAGE, RESUME_STATE_NOT_FOUND_MESSAGE,
    RESUME_STATE_NOT_READ_MESSAGE, WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE,
    WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE, WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE,
    WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE, WORKFLOW_TURNED_OFF_MESSAGE,
};
use crate::principal::{RunAsKind, RunPrincipal};
use crate::redaction::{
    cap_workflow_logs_text, get_secret_values_for_redaction, get_secret_workflow_variable_values,
    redact_secrets_from_json, redact_secrets_from_string, redact_sensitive_fields, SensitiveValues,
};
use crate::step_trace::{kept_step, redact_stored_step};
use crate::template::{
    refresh_referenced_oauth_variables, unresolved_references, EmptyValueOptions, StorageMap,
    TemplateEngine, UnreadableJsonArgument, UnusableArgument,
};
use crate::types::{
    ExecuteWorkflowRequest, ResumeState, UnhandledStepFailure, WorkflowDefinition, WorkflowError,
    WorkflowLogRecord, WorkflowNode, WorkflowStatus, WorkflowStepTraceEntry,
    WorkflowStepTraceWarning, WorkflowVariable,
};
use chrono::{DateTime, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_config::TextRoom;
use ou_db_pg::trial_features::{workflow_component_calls_out, TrialHeldBackFeature};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Outcome of the pre-flight gate checks before a workflow run enters `Running`.
enum PreflightOutcome {
    ReturnLog(Box<WorkflowLogRecord>),
    /// The run goes on, from its log as its row holds it, if it has one, and one that waited
    /// with what it had found.
    Proceed {
        resume: Option<ResumeState>,
        existing_log: Option<Box<WorkflowLogRecord>>,
    },
}

/// Outcome of resolving a single step's arguments (OAuth refresh + templates).
struct ResolvedStepArguments {
    resolved_args: JsObject,
    empty_opts: EmptyValueOptions,
    step_warnings: Vec<WorkflowStepTraceWarning>,
}

/// Mutable state threaded through the steps of a single [`WorkflowEngine::run_request`] call.
struct WorkflowRunState<'a> {
    engine: &'a WorkflowEngine,
    req: ExecuteWorkflowRequest,
    workflow: WorkflowDefinition,
    now: DateTime<Utc>,
    timeout_ms: u64,
    deadline: Instant,
    log_id: String,
    is_resume: bool,
    resume: Option<ResumeState>,
    withhold_global: bool,
    variables: Vec<WorkflowVariable>,
    storage: StorageMap,
    secrets: Vec<String>,
    sensitive_values: SensitiveValues,
    pending_stack: VecDeque<String>,
    executed_components: HashSet<String>,
    unhandled_step_failures: Vec<UnhandledStepFailure>,
    raw_logs: Vec<String>,
    step_trace: Vec<WorkflowStepTraceEntry>,
    kept: TextRoom,
    log_record: WorkflowLogRecord,
    final_status: WorkflowStatus,
    suspended: bool,
}

impl WorkflowEngine {
    pub(super) async fn run_request(
        &self,
        req: ExecuteWorkflowRequest,
        job: RunJob,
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

        let (resume, existing_log) = match self
            .check_preflight((&req, job), &workflow, existing_log, now, cancelled)
            .await?
        {
            PreflightOutcome::ReturnLog(log) => return Ok(*log),
            PreflightOutcome::Proceed {
                resume,
                existing_log,
            } => (resume, existing_log.map(|log| *log)),
        };

        let mut state = WorkflowRunState::initialize(
            self,
            RunInitParams {
                req,
                workflow,
                existing_log,
                log_id,
                resume,
                now,
                started_instant,
            },
        )
        .await?;

        // Every step with its component (Node's `makeRunStack`): a step whose
        // component is unknown stops the run before any step runs or any
        // principal/side-effect work happens.
        let mut steps: HashMap<String, (WorkflowNode, &ComponentDescriptor)> =
            HashMap::with_capacity(state.workflow.graph.nodes.len());
        for node in &state.workflow.graph.nodes {
            let Some(desc) = self.registry.get(&node.component_id) else {
                state
                    .raw_logs
                    .push(format!("Metadata not found for {}", node.component_id));
                state.final_status = WorkflowStatus::Error;
                return state.finalize_and_save().await;
            };
            steps.insert(node.id.clone(), (node.clone(), desc));
        }

        state.seed_initial_queue(&steps);

        let child_invoker = state.build_child_invoker();
        let Some(principal) = state.resolve_run_principal().await? else {
            return Ok(state.log_record);
        };

        state
            .run_bfs_loop(&steps, &child_invoker, &principal)
            .await?;
        state.finalize_and_save().await
    }

    async fn check_preflight(
        &self,
        (req, job): (&ExecuteWorkflowRequest, RunJob),
        workflow: &WorkflowDefinition,
        existing_log: Option<WorkflowLogRecord>,
        now: DateTime<Utc>,
        cancelled: &mut bool,
    ) -> Result<PreflightOutcome, WorkflowError> {
        let due = job.due(existing_log.as_ref());
        if let Some(log) = existing_log.as_ref().filter(|_| due == RunDue::Nothing) {
            *cancelled = true;
            return Ok(PreflightOutcome::ReturnLog(Box::new(log.clone())));
        }
        let is_waiting = existing_log
            .as_ref()
            .is_some_and(|log| log.workflow_status == WorkflowStatus::Waiting);
        let is_resume = due == RunDue::GoOn || req.resume_state.is_some();
        let has_resume_state = req.resume_state.is_some()
            || existing_log
                .as_ref()
                .is_some_and(|log| log.resume_data.is_some());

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

        // Only a person's test run starts a workflow that is turned off
        // (QueueWorkflow refuses everything else before a run exists).
        // Checked before blocked-project and trial gates so an archived or
        // turned-off workflow gives its own answer first (RunWorkflow.ts).
        if cancellation.is_none() && !workflow.is_enabled && !req.is_test_run && !is_resume {
            return Err(WorkflowError::BadData(
                WORKFLOW_TURNED_OFF_MESSAGE.to_string(),
            ));
        }

        // A project a master admin blocked runs nothing until it is unblocked:
        // stops queued runs, scheduled firings, and runs waking from Sleep or
        // RequestApproval (`RunWorkflow.stopRunOfBlockedProject`).
        let is_blocked_cancellation = cancellation.is_none()
            && !workflow.project_id.is_empty()
            && self.store.is_project_blocked(&workflow.project_id).await?;
        let cancellation = if is_blocked_cancellation {
            Some(WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE.to_string())
        } else {
            cancellation
        };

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

        // Only one job takes a run off its wait, whether it goes on or is cancelled here. A job
        // that comes second leaves the run and its log to the first.
        let existing_log = match existing_log {
            Some(waiting) if is_waiting => {
                let taken = self.store.take_waiting_run(&waiting.id, now).await?;
                if taken.is_none() {
                    *cancelled = true;
                    let log = self.store.get_log(&waiting.id).await?.unwrap_or(waiting);
                    return Ok(PreflightOutcome::ReturnLog(Box::new(log)));
                }
                taken
            }
            other => other,
        };

        // A run whose state cannot be read ends here: going on without it would pass over the
        // steps after the wait as if they had run.
        let mut cancellation = cancellation;
        let mut resume = req.resume_state.clone();
        if is_resume && resume.is_none() && cancellation.is_none() {
            let stored = existing_log
                .as_ref()
                .and_then(|log| log.resume_data.clone());
            match stored.map(serde_json::from_value) {
                Some(Ok(state)) => resume = Some(state),
                Some(Err(err)) => {
                    tracing::warn!(%err, workflow_id = %workflow.id, "a waiting workflow run's state cannot be read");
                    cancellation = Some(RESUME_STATE_NOT_READ_MESSAGE.to_string());
                }
                None => cancellation = Some(RESUME_STATE_NOT_FOUND_MESSAGE.to_string()),
            }
        }

        if let Some(message) = cancellation {
            *cancelled = true;
            // Node skips a scheduled run, which has no log, without writing one.
            let mut log = existing_log.ok_or_else(|| {
                if is_blocked_cancellation {
                    WorkflowError::ProjectBlocked(message.clone())
                } else {
                    WorkflowError::BadData(message.clone())
                }
            })?;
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
            return Ok(PreflightOutcome::ReturnLog(Box::new(log)));
        }

        Ok(PreflightOutcome::Proceed {
            resume,
            existing_log: existing_log.map(Box::new),
        })
    }
}

struct RunInitParams {
    req: ExecuteWorkflowRequest,
    workflow: WorkflowDefinition,
    existing_log: Option<WorkflowLogRecord>,
    log_id: String,
    resume: Option<ResumeState>,
    now: DateTime<Utc>,
    started_instant: Instant,
}

struct SuspendRunParams<'a> {
    node: &'a WorkflowNode,
    execute_port: &'a str,
    redacted_args: Value,
    redacted_rv: Value,
    step_warnings: &'a [WorkflowStepTraceWarning],
    recorded_empty_paths: &'a [String],
    all_redaction_texts: &'a [String],
    suspend_ms: u64,
}

impl<'a> WorkflowRunState<'a> {
    async fn initialize(
        engine: &'a WorkflowEngine,
        params: RunInitParams,
    ) -> Result<Self, WorkflowError> {
        let RunInitParams {
            req,
            workflow,
            existing_log,
            log_id,
            resume,
            now,
            started_instant,
        } = params;
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(engine.config.workflow_timeout_ms)
            .max(1);
        let deadline = started_instant + Duration::from_millis(timeout_ms);
        // A run that goes on after its wait goes on with its log, its steps and what it had
        // found; one that starts has a log of its own, whatever its row said until now.
        let waited = existing_log.as_ref().filter(|_| resume.is_some());

        // Freshly read variables from DB (NEVER restored from `resumeData`!).
        let withhold_global = workflow.run_as.should_withhold_global_variables();
        let variables = engine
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

        let secrets = get_secret_workflow_variable_values(&variables);
        let sensitive_values = SensitiveValues::new();

        let mut raw_logs: Vec<String> = waited
            .filter(|l| !l.logs.is_empty())
            .map(|l| vec![l.logs.clone()])
            .unwrap_or_default();
        if req.is_dry_run && resume.is_none() {
            raw_logs.push(DRY_RUN_STARTED_LINE.to_string());
        }
        let step_trace: Vec<WorkflowStepTraceEntry> =
            waited.map(|l| l.step_trace.clone()).unwrap_or_default();

        let log_record = WorkflowLogRecord {
            id: log_id.clone(),
            project_id: workflow.project_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_status: WorkflowStatus::Running,
            // What a run did before it waited stays on its row while it goes on: this is saved
            // before the run ends, and a run whose worker stops never ends.
            logs: existing_log
                .as_ref()
                .map(|l| l.logs.clone())
                .unwrap_or_default(),
            step_trace: step_trace.clone(),
            trigger_values: existing_log
                .as_ref()
                .map_or_else(|| kept_trigger_values(&req), |l| l.trigger_values.clone()),
            // Kept until it ends or waits again, as Node keeps it: a run whose server stops goes
            // on from here once more.
            resume_data: waited.and_then(|l| l.resume_data.clone()),
            resume_at: None,
            created_at: existing_log.as_ref().map_or(now, |l| l.created_at),
            // Preserve original `started_at` across sleep/approval resumes!
            started_at: waited.and_then(|l| l.started_at).or(Some(now)),
            // Stamp fresh `updated_at` when transitioning into `Running`.
            updated_at: now,
            completed_at: None,
            started_by_user_id: req.started_by_user_id.clone().or_else(|| {
                existing_log
                    .as_ref()
                    .and_then(|l| l.started_by_user_id.clone())
            }),
            run_as: workflow.run_as.clone(),
            run_as_given_by_user_id: existing_log
                .as_ref()
                .and_then(|l| l.run_as_given_by_user_id.clone()),
            run_as_given_by_api_key_id: existing_log
                .as_ref()
                .and_then(|l| l.run_as_given_by_api_key_id.clone()),
            run_as_given_by_api_key_name: existing_log
                .as_ref()
                .and_then(|l| l.run_as_given_by_api_key_name.clone()),
            is_test_run: req.is_test_run,
            is_dry_run: req.is_dry_run,
        };
        engine.store.save_log(log_record.clone()).await?;

        Ok(Self {
            engine,
            req,
            workflow,
            now,
            timeout_ms,
            deadline,
            log_id,
            is_resume: resume.is_some(),
            resume,
            withhold_global,
            variables,
            storage,
            secrets,
            sensitive_values,
            pending_stack: VecDeque::new(),
            executed_components: HashSet::new(),
            unhandled_step_failures: Vec::new(),
            raw_logs,
            step_trace,
            kept: TextRoom::of_megabytes(engine.config.max_values_mb),
            log_record,
            final_status: WorkflowStatus::Success,
            suspended: false,
        })
    }

    fn seed_initial_queue(
        &mut self,
        steps: &HashMap<String, (WorkflowNode, &ComponentDescriptor)>,
    ) {
        if let Some(resume) = self.resume.take() {
            self.pending_stack = resume.pending_stack;
            self.executed_components = resume.executed_components.into_iter().collect();
            for (node_id, rv) in resume.component_return_values {
                // What the steps before the Sleep marked sensitive stays so,
                // by each step's own component.
                if let Some((_, desc)) = steps.get(node_id.as_str()) {
                    let sens_ids: Vec<&str> = desc
                        .sensitive_return_value_ids
                        .iter()
                        .map(String::as_str)
                        .collect();
                    self.sensitive_values.carry(&rv, &sens_ids);
                }
                self.storage.components.insert(node_id, rv);
            }
            self.unhandled_step_failures = resume.unhandled_step_failures;
        } else {
            if let Some(ref only_node_id) = self.req.run_only_component_id {
                if steps.contains_key(only_node_id.as_str()) {
                    self.pending_stack.push_back(only_node_id.clone());
                } else {
                    self.raw_logs.push(format!(
                        "Cannot run step {only_node_id}: there is no step with that id in this workflow."
                    ));
                    self.final_status = WorkflowStatus::Error;
                }
            } else if let Some(trigger) = self.workflow.graph.trigger_node() {
                self.pending_stack.push_back(trigger.id.clone());
            } else {
                // A run starts at its trigger; without one, nothing runs.
                self.raw_logs.push(NO_STEPS_TO_RUN_MESSAGE.to_string());
                self.final_status = WorkflowStatus::Error;
            }
            if !self.pending_stack.is_empty() {
                // Outputs of earlier steps pinned for this run (`pinnedStepOutputs`),
                // whether it tests one step or all: only objects, as Node takes them.
                let mut pinned = Vec::new();
                for (k, v) in &self.req.pinned_step_outputs {
                    if v.as_object().is_some() {
                        self.storage.components.insert(k.clone(), v.clone());
                        pinned.push(k.as_str());
                    }
                }
                if !pinned.is_empty() {
                    self.raw_logs.push(format!(
                        "Using pinned upstream outputs for steps: {}.",
                        pinned.join(", ")
                    ));
                }
            }
        }
    }

    fn build_child_invoker(&self) -> Arc<dyn ChildWorkflowInvoker> {
        let mut next_call_chain = self.req.call_chain.clone();
        next_call_chain.push(self.workflow.id.clone());
        Arc::new(EngineChildInvoker {
            parent_project_id: self.workflow.project_id.clone(),
            caller_run_as: self.workflow.run_as.clone(),
            call_chain: next_call_chain,
            store: Arc::clone(&self.engine.store),
            queue: Arc::clone(&self.engine.queue),
        })
    }

    /// Persists an error log when resolving the run's authority or billing plan fails.
    async fn persist_principal_resolution_error(
        &mut self,
        err: &WorkflowError,
    ) -> Result<(), WorkflowError> {
        self.raw_logs.push(err.to_string());
        let all_redaction_texts = combine_redaction_texts(&self.secrets, &self.sensitive_values);
        let joined_logs = self.raw_logs.join("\n");
        let redacted_logs = redact_secrets_from_string(&joined_logs, &all_redaction_texts);
        let capped_logs = cap_workflow_logs_text(&redacted_logs, self.engine.config.max_log_chars);
        let finished_now = Utc::now();
        self.log_record.workflow_status = WorkflowStatus::Error;
        self.log_record.logs = capped_logs;
        self.log_record.step_trace = redact_step_trace(
            &self.step_trace,
            &self.sensitive_values,
            &all_redaction_texts,
        );
        self.log_record.updated_at = finished_now;
        self.log_record.resume_data = None;
        self.log_record.resume_at = None;
        self.log_record.completed_at = Some(finished_now);
        self.engine.store.save_log(self.log_record.clone()).await
    }

    /// Resolves Run-As authority grant (`WorkflowRunAsAuthority.resolveForRun`), run-as audit
    /// metadata (`WorkflowPrincipal.getRunAsAudit`), and the project's billing plan + unpaid
    /// subscription standing (`CallerPlan.withPlan`).
    /// On failure, persists the error log and returns `Ok(None)`.
    async fn resolve_run_principal(&mut self) -> Result<Option<RunPrincipal>, WorkflowError> {
        let resolved_grant = match self.engine.store.resolve_run_as_grant(&self.workflow).await {
            Ok(grant) => grant,
            Err(err) => {
                self.persist_principal_resolution_error(&err).await?;
                return Ok(None);
            }
        };

        let resolved_plan = match self
            .engine
            .store
            .resolve_project_plan(&self.workflow.project_id)
            .await
        {
            Ok(plan) => plan,
            Err(err) => {
                self.persist_principal_resolution_error(&err).await?;
                return Ok(None);
            }
        };

        let run_as_audit = resolved_grant.audit();
        // Record resolved Run-As & giver audit columns on the run's WorkflowLog
        // (`RunWorkflow.recordStartupAndRunAs`, #9695 / #9765).
        self.log_record.run_as = match resolved_grant.run_as {
            RunAsKind::Default => crate::types::WorkflowRunAs::Default,
            RunAsKind::ProjectOwner => crate::types::WorkflowRunAs::ProjectOwner,
            RunAsKind::CustomRole => {
                let perms = match &self.workflow.run_as {
                    crate::types::WorkflowRunAs::CustomRole { permissions, .. } => {
                        permissions.clone()
                    }
                    _ => std::collections::BTreeSet::new(),
                };
                crate::types::WorkflowRunAs::CustomRole {
                    role_id: resolved_grant.custom_role_id.clone().unwrap_or_default(),
                    role_name: run_as_audit.custom_role_name.clone(),
                    permissions: perms,
                }
            }
        };
        let is_given_by_api_key = run_as_audit.given_by_api_key_id.is_some();
        self.log_record.run_as_given_by_user_id = if is_given_by_api_key {
            None
        } else {
            run_as_audit.given_by_user_id.clone()
        };
        self.log_record.run_as_given_by_api_key_id = run_as_audit.given_by_api_key_id.clone();
        self.log_record.run_as_given_by_api_key_name = if is_given_by_api_key {
            run_as_audit.given_by_name.clone()
        } else {
            None
        };
        if resolved_grant.is_raised() {
            self.engine.store.save_log(self.log_record.clone()).await?;
        }

        let (plan, is_subscription_unpaid) = match resolved_plan {
            Some(project_plan) => (Some(project_plan.plan), project_plan.is_subscription_unpaid),
            None => (None, false),
        };

        Ok(Some(RunPrincipal {
            project_id: self.workflow.project_id.clone(),
            workflow_id: self.workflow.id.clone(),
            workflow_name: Some(self.workflow.name.clone()),
            run_as: self.workflow.run_as.clone(),
            grant: Some(resolved_grant),
            run_as_audit: Some(run_as_audit),
            plan,
            is_subscription_unpaid,
        }))
    }

    /// Main FIFO BFS DAG loop.
    async fn run_bfs_loop(
        &mut self,
        steps: &HashMap<String, (WorkflowNode, &ComponentDescriptor)>,
        child_invoker: &Arc<dyn ChildWorkflowInvoker>,
        principal: &RunPrincipal,
    ) -> Result<(), WorkflowError> {
        while let Some(node_id) = self.pending_stack.pop_front() {
            // Global deadline check BEFORE every step.
            if Instant::now() >= self.deadline {
                self.raw_logs.extend(timed_out_lines(self.timeout_ms));
                self.final_status = WorkflowStatus::Timeout;
                break;
            }

            // Strict cycle detection. A step that waited to run again (`RequestApproval`) is not
            // among the executed.
            if self.executed_components.contains(&node_id) {
                self.raw_logs.push(format!(
                    "Cyclic Workflow Detected. Cannot execute {node_id} when it has already been executed."
                ));
                self.final_status = WorkflowStatus::Error;
                break;
            }

            let Some((node, desc)) = steps.get(node_id.as_str()) else {
                self.raw_logs
                    .push(format!("Component with ID {node_id} not found."));
                self.final_status = WorkflowStatus::Error;
                break;
            };

            let Some(resolved) = self.resolve_step_arguments(node, desc).await else {
                break;
            };

            let mut step_logs = Vec::new();
            let outcome_res = self
                .execute_or_simulate_step(
                    node,
                    desc,
                    &resolved.resolved_args,
                    child_invoker,
                    principal,
                    &mut step_logs,
                )
                .await;

            // Global deadline check AFTER every step.
            if Instant::now() >= self.deadline {
                self.raw_logs.extend(step_logs);
                self.raw_logs.extend(timed_out_lines(self.timeout_ms));
                self.final_status = WorkflowStatus::Timeout;
                break;
            }

            match outcome_res.and_then(|outcome| self.kept_outcome(outcome, &step_logs)) {
                Ok(outcome) => {
                    let should_stop = self
                        .handle_step_outcome(node, desc, resolved, step_logs, outcome)
                        .await?;
                    if should_stop {
                        break;
                    }
                }
                Err(err) => {
                    self.record_step_error(
                        node,
                        desc,
                        resolved.resolved_args,
                        &resolved.step_warnings,
                        &resolved.empty_opts.recorded_empty_paths,
                        step_logs,
                        err,
                    );
                    break;
                }
            }
        }
        Ok(())
    }

    /// What a step came to, once there is room for what it returned and logged.
    fn kept_outcome(
        &self,
        outcome: ComponentRunOutcome,
        step_logs: &[String],
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let logged = step_logs.iter().map(String::len).sum();
        self.kept
            .take(logged)
            .and_then(|()| self.kept.take_value(&outcome.return_values))
            .map(|()| outcome)
            .map_err(|_| {
                let max_mb = self.engine.config.max_values_mb;
                WorkflowError::BadData(format!(
                    "What the steps of this run returned and logged takes more than {max_mb} MB of memory. Let them return less, such as fewer records at a time."
                ))
            })
    }

    /// Adds a step to the run's trace.
    fn trace(&mut self, entry: WorkflowStepTraceEntry) {
        self.step_trace.push(kept_step(entry));
    }

    async fn resolve_step_arguments(
        &mut self,
        node: &WorkflowNode,
        desc: &ComponentDescriptor,
    ) -> Option<ResolvedStepArguments> {
        // JIT OAuth 2.0 variable refresh before step interpolation: the
        // variables the step's own arguments name, not a trigger's payload.
        let refreshed = match refresh_referenced_oauth_variables(
            &node.arguments,
            &mut self.variables,
            &mut self.storage,
            self.withhold_global,
            self.engine.oauth_refresher.as_ref(),
            self.now,
            self.deadline,
        )
        .await
        {
            Ok(refreshed) => refreshed,
            Err(err) => {
                self.raw_logs.push(err.to_string());
                self.final_status = WorkflowStatus::Error;
                return None;
            }
        };
        self.raw_logs.extend(refreshed.logs);
        if !refreshed.new_secrets.is_empty() {
            let mut combined = std::mem::take(&mut self.secrets);
            combined.extend(refreshed.new_secrets);
            self.secrets = get_secret_values_for_redaction(combined.iter().map(String::as_str));
        }

        // Single-pass template interpolation (with JSONValueSlots for JSON/Query/Select args).
        let storage_obj = self.storage.to_json_object();
        let mut resolved_args = JsObject::new();
        let mut empty_opts = EmptyValueOptions::default();
        let mut unreadable_argument = None;
        let room = TextRoom::of_megabytes(self.engine.config.max_settings_mb);
        // What is noticed about the step as its settings are filled in, kept for its
        // trace entry (`currentStepWarnings`).
        let mut step_warnings: Vec<WorkflowStepTraceWarning> = Vec::new();
        for (arg_id, raw_val) in &node.arguments {
            let is_json_arg = desc.json_argument_ids.iter().any(|id| id == arg_id);
            let takes_empty = desc.takes_empty_values(arg_id);
            let rendered = TemplateEngine::render_value(
                &storage_obj,
                raw_val,
                is_json_arg,
                if takes_empty {
                    Some(&mut empty_opts)
                } else {
                    None
                },
                &room,
            );
            // `logUnresolvedReferences`: a reference that went in and came out unchanged
            // was left as literal text, which the run says out loud - in its log and on
            // the step - and which fails the step when the run asked for that.
            let unresolved = match &rendered {
                Ok(value) => unresolved_references(raw_val, value),
                Err(UnusableArgument::Unreadable(unreadable)) => {
                    unresolved_references(raw_val, &unreadable.text.as_str().into())
                }
                Err(UnusableArgument::TooLong(_)) => Vec::new(),
            };
            if !unresolved.is_empty() {
                let message = unresolved_references_message(&unresolved, arg_id);
                self.raw_logs.push(format!("Warning: {message}"));
                step_warnings.push(WorkflowStepTraceWarning {
                    message: message.clone(),
                    argument_id: Some(arg_id.clone()),
                    unresolved_references: unresolved,
                });
                if self.req.fail_on_unresolved_references {
                    unreadable_argument = Some(message);
                    break;
                }
            }
            match rendered {
                Ok(interpolated) => {
                    resolved_args.insert(arg_id.clone(), interpolated);
                }
                Err(UnusableArgument::Unreadable(unreadable)) => {
                    let is_sensitive = desc.sensitive_argument_ids.iter().any(|id| id == arg_id);
                    unreadable_argument = Some(unreadable_argument_message(
                        arg_id,
                        is_sensitive,
                        &unreadable,
                    ));
                    break;
                }
                Err(UnusableArgument::TooLong(too_long)) => {
                    unreadable_argument = Some(format!(
                        "Setting {arg_id} cannot be filled in: with the values they name, the settings of this step come to {too_long}. Name less in them, such as one field in place of a whole record."
                    ));
                    break;
                }
            }
        }
        // An argument that cannot be read stops the run before its step
        // starts; the trace ends on that step, which failed (Node's
        // getComponentArguments and the recordStep before its rethrow).
        if let Some(message) = unreadable_argument {
            let all_redaction_texts =
                combine_redaction_texts(&self.secrets, &self.sensitive_values);
            self.trace(WorkflowStepTraceEntry {
                node_id: node.id.clone(),
                component_id: node.component_id.clone(),
                status: "Error".to_string(),
                execute_port: String::new(),
                arguments: json!({}),
                return_values: json!({}),
                warnings: redact_warnings(&step_warnings, &all_redaction_texts),
                error_message: Some(redact_secrets_from_string(&message, &all_redaction_texts)),
                finished_at: Utc::now(),
                stored: None,
            });
            self.raw_logs.push(message);
            self.final_status = WorkflowStatus::Error;
            return None;
        }
        // A trigger's values are handed to it as they came, over its own
        // arguments: they are never read as templates (as in Node).
        if node.is_trigger {
            if let JsValue::Object(values) = std::mem::take(&mut self.req.data) {
                for (key, value) in values {
                    resolved_args.insert(key, value);
                }
            }
        }

        Some(ResolvedStepArguments {
            resolved_args,
            empty_opts,
            step_warnings,
        })
    }

    async fn execute_or_simulate_step(
        &self,
        node: &WorkflowNode,
        desc: &ComponentDescriptor,
        resolved_args: &JsObject,
        child_invoker: &Arc<dyn ChildWorkflowInvoker>,
        principal: &RunPrincipal,
        step_logs: &mut Vec<String>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let remaining_ms = self
            .deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        let sens_arg_ids: Vec<&str> = desc
            .sensitive_argument_ids
            .iter()
            .map(String::as_str)
            .collect();

        // A dry run runs the steps without side effects; any other step is
        // not run, and the run says what it would have done and goes on
        // (Node's `simulateDryRunComponent`).
        if self.req.is_dry_run && !desc.is_dry_run_executable {
            let summary = format!("[Dry run] Would execute {} ({})", desc.title, node.id);
            step_logs.push(format!(
                "{summary} — skipped external side effect in dry-run mode."
            ));
            let shown = redact_sensitive_fields(&resolved_args.clone().into(), &sens_arg_ids);
            return Ok(ComponentRunOutcome::ok(
                dry_run_port(desc),
                JsObject::from([
                    ("dryRun", JsValue::Bool(true)),
                    ("simulatedMessage", summary.into()),
                    ("resolvedArguments", shown),
                ]),
            ));
        }

        let mut run_ctx = ComponentRunContext {
            project_id: &self.workflow.project_id,
            workflow_id: &self.workflow.id,
            workflow_name: Some(&self.workflow.name),
            workflow_log_id: &self.log_id,
            node_id: &node.id,
            is_resume: self.is_resume,
            started_by_user_id: self.log_record.started_by_user_id.as_deref(),
            remaining_workflow_ms: remaining_ms,
            script_timeout_ms: self.engine.config.script_timeout_ms,
            configured_arguments: Some(&node.arguments),
            now: Utc::now(),
            ssrf_policy: &self.engine.config.ssrf_policy,
            dns_lookup: Arc::clone(&self.engine.dns_lookup),
            sandbox_http_bridge: self.engine.sandbox_http_bridge.clone(),
            sandbox_runner: &self.engine.sandbox_runner,
            principal,
            model_store: Arc::clone(&self.engine.model_store),
            approval_store: Arc::clone(&self.engine.approval_store),
            integration_backend: Arc::clone(&self.engine.integration_backend),
            child_invoker: Arc::clone(child_invoker),
            logs: step_logs,
        };
        let component_started = Instant::now();
        let ran = self
            .engine
            .registry
            .execute(&node.component_id, resolved_args, &mut run_ctx)
            .await;
        count_workflow_component(&node.component_id, &ran, component_started);
        ran
    }

    /// Processes a successful component outcome, routing outgoing edges or suspending the run.
    /// Returns `Ok(true)` if the BFS loop should terminate (suspended or resume serialization failed).
    async fn handle_step_outcome(
        &mut self,
        node: &WorkflowNode,
        desc: &ComponentDescriptor,
        resolved: ResolvedStepArguments,
        step_logs: Vec<String>,
        outcome: ComponentRunOutcome,
    ) -> Result<bool, WorkflowError> {
        self.raw_logs.extend(step_logs);

        let sens_arg_ids: Vec<&str> = desc
            .sensitive_argument_ids
            .iter()
            .map(String::as_str)
            .collect();
        // Carry any sensitive outputs produced by this step for downstream redaction!
        let sens_ret_ids: Vec<&str> = desc
            .sensitive_return_value_ids
            .iter()
            .map(String::as_str)
            .collect();
        self.sensitive_values
            .carry(&outcome.return_values, &sens_ret_ids);

        let all_redaction_texts = combine_redaction_texts(&self.secrets, &self.sensitive_values);
        let args = resolved.resolved_args.into();
        let redacted_args = self.redacted(&args, &sens_arg_ids, &all_redaction_texts);
        drop(args);
        let redacted_rv =
            self.redacted(&outcome.return_values, &sens_ret_ids, &all_redaction_texts);
        let error_msg = outcome
            .return_values
            .get("error")
            .and_then(JsValue::as_str)
            .map(|m| redact_secrets_from_string(m, &all_redaction_texts));

        // RequestApproval waits to run this step again; any other
        // step is done, and the run goes on along its port.
        if outcome.reenter_current_component_on_resume && outcome.suspend_for_ms.is_some() {
            self.pending_stack.push_front(node.id.clone());
        } else {
            self.executed_components.insert(node.id.clone());
            self.storage
                .components
                .insert(node.id.clone(), outcome.return_values);
            // A test of one step runs nothing after it (Node takes its
            // ports away), so a failure there is not handled.
            let effective_port = self.effective_outgoing_port(node, &outcome.execute_port);
            let targets = if self.req.run_only_component_id.is_some() {
                Vec::new()
            } else {
                self.workflow
                    .graph
                    .outgoing_targets(&node.id, &effective_port)
            };
            if effective_port == "error" && targets.is_empty() {
                // Unhandled error port: record failure, continue draining unrelated pending branches!
                self.unhandled_step_failures.push(UnhandledStepFailure {
                    node_id: node.id.clone(),
                    title: desc.title.clone(),
                });
            } else {
                queue_steps(&mut self.pending_stack, targets);
            }
        }

        // A step that sleeps suspends the run only when something is
        // left to run after it, as in Node.
        if let Some(suspend_ms) = outcome
            .suspend_for_ms
            .filter(|_| !self.pending_stack.is_empty())
        {
            self.suspend_run(SuspendRunParams {
                node,
                execute_port: &outcome.execute_port,
                redacted_args,
                redacted_rv,
                step_warnings: &resolved.step_warnings,
                recorded_empty_paths: &resolved.empty_opts.recorded_empty_paths,
                all_redaction_texts: &all_redaction_texts,
                suspend_ms,
            })
            .await?;
            return Ok(true);
        }

        let step_status = if self.req.is_dry_run && !desc.is_dry_run_executable {
            "DryRunSimulated"
        } else if outcome.execute_port == "error" {
            "Error"
        } else {
            "Success"
        };

        self.trace(WorkflowStepTraceEntry {
            node_id: node.id.clone(),
            component_id: node.component_id.clone(),
            status: step_status.to_string(),
            execute_port: outcome.execute_port,
            arguments: redacted_args,
            return_values: redacted_rv,
            warnings: step_warnings_with_empty_values(
                &resolved.step_warnings,
                &resolved.empty_opts.recorded_empty_paths,
                &all_redaction_texts,
            ),
            error_message: error_msg,
            finished_at: Utc::now(),
            stored: None,
        });
        Ok(false)
    }

    /// A step's arguments, or what it returned, as the run writes them down.
    fn redacted(&self, values: &JsValue, sensitive_ids: &[&str], texts: &[String]) -> Value {
        let without_fields = redact_sensitive_fields(values, sensitive_ids);
        let without_carried = self.sensitive_values.redact_carried_values(&without_fields);
        drop(without_fields);
        redact_secrets_from_json(&without_carried, texts).into()
    }

    fn effective_outgoing_port(&self, node: &WorkflowNode, execute_port: &str) -> String {
        if node.is_trigger && node.component_id == "manual" {
            if !self
                .workflow
                .graph
                .outgoing_targets(&node.id, "success")
                .is_empty()
            {
                return "success".to_string();
            }
        } else if node.is_trigger
            && node.component_id == "schedule"
            && !self
                .workflow
                .graph
                .outgoing_targets(&node.id, "execute")
                .is_empty()
        {
            return "execute".to_string();
        }
        execute_port.to_string()
    }

    async fn suspend_run(&mut self, params: SuspendRunParams<'_>) -> Result<(), WorkflowError> {
        let SuspendRunParams {
            node,
            execute_port,
            redacted_args,
            redacted_rv,
            step_warnings,
            recorded_empty_paths,
            all_redaction_texts,
            suspend_ms,
        } = params;
        self.raw_logs.push(format!(
            "Workflow suspended for {suspend_ms}ms. It will resume automatically."
        ));
        // Build durable ResumeState — NEVER contains variables, secrets, or OAuth tokens!
        let resume_state = ResumeState {
            pending_stack: self.pending_stack.clone(),
            executed_components: self.executed_components.iter().cloned().collect(),
            component_return_values: self.storage.components.clone(),
            unhandled_step_failures: self.unhandled_step_failures.clone(),
        };
        let resume_json =
            match resume_state.to_bounded_json(self.engine.config.max_resume_data_bytes) {
                Ok(j) => j,
                Err(err) => {
                    self.raw_logs.push(err.to_string());
                    self.final_status = WorkflowStatus::Error;
                    return Ok(());
                }
            };

        self.trace(WorkflowStepTraceEntry {
            node_id: node.id.clone(),
            component_id: node.component_id.clone(),
            status: "Waiting".to_string(),
            execute_port: execute_port.to_string(),
            arguments: redacted_args,
            return_values: redacted_rv,
            warnings: step_warnings_with_empty_values(
                step_warnings,
                recorded_empty_paths,
                all_redaction_texts,
            ),
            error_message: None,
            finished_at: Utc::now(),
            stored: None,
        });

        let resume_at = Utc::now() + chrono::Duration::milliseconds(suspend_ms as i64);
        let joined_logs = self.raw_logs.join("\n");
        let redacted_logs = redact_secrets_from_string(&joined_logs, all_redaction_texts);
        let capped_logs = cap_workflow_logs_text(&redacted_logs, self.engine.config.max_log_chars);
        let suspended_now = Utc::now();
        self.log_record.workflow_status = WorkflowStatus::Waiting;
        self.log_record.logs = capped_logs;
        self.log_record.step_trace = redact_step_trace(
            &self.step_trace,
            &self.sensitive_values,
            all_redaction_texts,
        );
        self.log_record.resume_data = Some(resume_json);
        self.log_record.resume_at = Some(resume_at);
        self.log_record.updated_at = suspended_now;
        self.final_status = WorkflowStatus::Waiting;
        self.suspended = true;

        // Persist `Waiting` + `resumeData` BEFORE enqueuing the wakeup job so a
        // fast worker can never claim the resume job before the row is committed.
        self.engine.store.save_log(self.log_record.clone()).await?;

        self.engine
            .queue
            .enqueue(QueuedWorkflowJob {
                request: ExecuteWorkflowRequest {
                    workflow_id: self.workflow.id.clone(),
                    workflow_log_id: Some(self.log_id.clone()),
                    data: self.log_record.trigger_values.clone(),
                    is_test_run: self.req.is_test_run,
                    is_dry_run: self.req.is_dry_run,
                    call_chain: self.req.call_chain.clone(),
                    run_only_component_id: None,
                    pinned_step_outputs: BTreeMap::new(),
                    resume_state: None,
                    started_by_user_id: self.log_record.started_by_user_id.clone(),
                    caller_run_as: self.req.caller_run_as.clone(),
                    timeout_ms: self.req.timeout_ms,
                    // Node's resume job carries no failOnUnresolvedReferences
                    // (`addResumeJobToQueue`): the steps after a wait warn.
                    fail_on_unresolved_references: false,
                },
                delay_ms: suspend_ms,
                idempotency_key: Some(format!(
                    "resume-{}-{}",
                    self.log_id,
                    Utc::now().timestamp_millis()
                )),
                is_resume: true,
            })
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_step_error(
        &mut self,
        node: &WorkflowNode,
        desc: &ComponentDescriptor,
        resolved_args: JsObject,
        step_warnings: &[WorkflowStepTraceWarning],
        recorded_empty_paths: &[String],
        step_logs: Vec<String>,
        err: WorkflowError,
    ) {
        self.raw_logs.extend(step_logs);
        let sens_arg_ids: Vec<&str> = desc
            .sensitive_argument_ids
            .iter()
            .map(String::as_str)
            .collect();
        let all_redaction_texts = combine_redaction_texts(&self.secrets, &self.sensitive_values);
        let args = resolved_args.into();
        let redacted_args = self.redacted(&args, &sens_arg_ids, &all_redaction_texts);
        drop(args);
        let redacted_err = redact_secrets_from_string(&err.to_string(), &all_redaction_texts);
        self.raw_logs
            .push(format!("Step '{}' failed: {redacted_err}", node.id));
        self.trace(WorkflowStepTraceEntry {
            node_id: node.id.clone(),
            component_id: node.component_id.clone(),
            status: "Error".to_string(),
            execute_port: "error".to_string(),
            arguments: redacted_args,
            return_values: json!({ "error": redacted_err }),
            warnings: step_warnings_with_empty_values(
                step_warnings,
                recorded_empty_paths,
                &all_redaction_texts,
            ),
            error_message: Some(redacted_err),
            finished_at: Utc::now(),
            stored: None,
        });
        self.final_status = match err {
            WorkflowError::Timeout(_) => WorkflowStatus::Timeout,
            _ => WorkflowStatus::Error,
        };
    }

    async fn finalize_and_save(mut self) -> Result<WorkflowLogRecord, WorkflowError> {
        // If any branch hit an unhandled error port while draining, mark overall run as Error!
        if !self.suspended
            && self.final_status == WorkflowStatus::Success
            && !self.unhandled_step_failures.is_empty()
        {
            self.raw_logs.push(UnhandledStepFailure::log_line(
                &self.unhandled_step_failures,
            ));
            self.final_status = WorkflowStatus::Error;
        }

        if self.suspended {
            return Ok(self.log_record);
        }

        // Apply final redaction + 512 KiB head+tail truncation across all logs and traces
        // (`RunWorkflow.ts` second-pass `redactWorkflowStepTrace` before persistence).
        let all_redaction_texts = combine_redaction_texts(&self.secrets, &self.sensitive_values);
        let joined_logs = self.raw_logs.join("\n");
        let redacted_logs = redact_secrets_from_string(&joined_logs, &all_redaction_texts);
        let capped_logs = cap_workflow_logs_text(&redacted_logs, self.engine.config.max_log_chars);

        let finished_now = Utc::now();
        self.log_record.workflow_status = self.final_status;
        self.log_record.logs = capped_logs;
        self.log_record.step_trace = redact_step_trace(
            &self.step_trace,
            &self.sensitive_values,
            &all_redaction_texts,
        );
        self.log_record.updated_at = finished_now;
        self.log_record.resume_data = None;
        self.log_record.resume_at = None;
        self.log_record.completed_at = Some(finished_now);

        self.engine.store.save_log(self.log_record.clone()).await?;
        Ok(self.log_record)
    }
}

/// Second-pass redaction over every trace entry before persistence (`redactWorkflowStepTrace`),
/// protecting traces restored from a suspended run and any values marked sensitive or refreshed
/// later in the run.
fn redact_step_trace(
    entries: &[WorkflowStepTraceEntry],
    sensitive_values: &SensitiveValues,
    redaction_texts: &[String],
) -> Vec<WorkflowStepTraceEntry> {
    let redact = |values: &Value| {
        redact_secrets_from_json(
            &sensitive_values.redact_carried_values(values),
            redaction_texts,
        )
    };
    entries
        .iter()
        .map(|entry| WorkflowStepTraceEntry {
            node_id: entry.node_id.clone(),
            component_id: entry.component_id.clone(),
            status: entry.status.clone(),
            execute_port: entry.execute_port.clone(),
            arguments: redact(&entry.arguments),
            return_values: redact(&entry.return_values),
            warnings: redact_warnings(&entry.warnings, redaction_texts),
            error_message: entry
                .error_message
                .as_deref()
                .map(|m| redact_secrets_from_string(m, redaction_texts)),
            finished_at: entry.finished_at,
            stored: entry
                .stored
                .as_ref()
                .map(|stored| redact_stored_step(stored, redact)),
        })
        .collect()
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
    // Each path once, however often a loop came by it.
    let mut named = HashSet::new();
    let empty_paths = empty_paths.iter().filter(|path| named.insert(*path));
    all.extend(empty_paths.map(|path| {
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

fn combine_redaction_texts(secrets: &[String], sensitive: &SensitiveValues) -> Vec<String> {
    let mut all: Vec<String> = secrets.to_vec();
    all.extend(sensitive.texts());
    get_secret_values_for_redaction(all.iter().map(String::as_str))
}
