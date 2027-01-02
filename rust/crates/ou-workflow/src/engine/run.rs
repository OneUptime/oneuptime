//! One run of a workflow, step by step ([`WorkflowEngine::run_request`], Node's `RunWorkflow`).
//! What it writes down about itself is in [`record`].

mod record;

use crate::builder::catalog::{self, Component};
use crate::child_workflow::{assert_run_may_start, EngineChildInvoker};
use crate::components::{
    ChildWorkflowInvoker, ComponentDescriptor, ComponentRunContext, ComponentRunOutcome,
};
use crate::engine::run_job::RunDue;
use crate::engine::run_log::{test_run_line, RunLog};
use crate::engine::{
    count_workflow_component, kept_trigger_values, QueuedWorkflowJob, RunJob, RunSeen,
    WorkflowEngine, DRY_RUN_STARTED_LINE, NO_STEPS_TO_RUN_MESSAGE, RESUME_STATE_NOT_FOUND_MESSAGE,
    RESUME_STATE_NOT_READ_MESSAGE, WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE,
    WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE, WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE,
    WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE, WORKFLOW_TURNED_OFF_MESSAGE,
};
use crate::principal::{RunAsGrant, RunPrincipal};
use crate::record_events::MAX_RECORD_TRIGGER_CHAIN_DEPTH;
use crate::record_fields::RecordFields;
use crate::redaction::{
    get_secret_workflow_variable_values, redact_sensitive_fields, texts_to_hide, SensitiveValues,
};
use crate::run_as;
use crate::run_memory::RunMemory;
use crate::step_log::StepLog;
use crate::step_trace::{
    kept_values, WorkflowStepTrace, WorkflowStepTraceEntry, WorkflowStepTraceWarning,
};
use crate::template::{
    refresh_referenced_oauth_variables, unresolved_references, EmptyValueOptions, StorageMap,
    TemplateEngine, UnreadableJsonArgument, UnusableArgument,
};
use crate::types::{
    ExecuteWorkflowRequest, ResumeState, UnhandledStepFailure, WorkflowDefinition, WorkflowError,
    WorkflowLogRecord, WorkflowNode, WorkflowStatus, WorkflowVariable,
};
use chrono::{DateTime, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_config::{each_once, TextRoom};
use ou_db_pg::trial_features::{workflow_component_calls_out, TrialHeldBackFeature};
use ou_runtime::faults::{caught, Panicked, ENDED_ON_OWN_FAULT};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The output of a step that failed.
const ERROR_PORT: &str = "error";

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

/// A step of a run's graph with what this server knows of its component.
struct RunStep<'a> {
    node: WorkflowNode,
    desc: &'a ComponentDescriptor,
    component: &'static Component,
}

impl RunStep<'_> {
    /// The settings its component does not have, which the API lets somebody save.
    fn unknown_settings(&self) -> impl Iterator<Item = &String> {
        let known = &self.component.arguments;
        let written = self.node.arguments.keys();
        written.filter(|id| !known.iter().any(|setting| setting.id == **id))
    }

    /// The settings the run writes nothing of but their names: the sensitive ones, and those
    /// nobody can say it of.
    fn hidden_settings(&self) -> Vec<&str> {
        let mut hidden = names(&self.desc.sensitive_argument_ids);
        hidden.extend(self.unknown_settings().map(String::as_str));
        hidden
    }
}

/// What the steps of a run are run with: each other, and in whose name.
struct RunSteps<'a> {
    by_id: HashMap<String, RunStep<'a>>,
    child_invoker: Arc<dyn ChildWorkflowInvoker>,
    principal: RunPrincipal,
}

/// What a run knows and has done so far.
struct WorkflowRunState<'a> {
    engine: &'a WorkflowEngine,
    req: ExecuteWorkflowRequest,
    workflow: WorkflowDefinition,
    now: DateTime<Utc>,
    timeout_ms: u64,
    deadline: Instant,
    log_id: String,
    is_resume: bool,
    /// The step the run waited at and comes back to (`RequestApproval`).
    waited_at: Option<String>,
    resume: Option<ResumeState>,
    withhold_global: bool,
    variables: Vec<WorkflowVariable>,
    storage: StorageMap,
    secrets: Vec<String>,
    sensitive_values: SensitiveValues,
    /// What is taken out of all the run writes: its secrets, and what its steps so far returned
    /// and their components mark sensitive.
    hidden: Vec<String>,
    pending_stack: VecDeque<String>,
    executed_components: HashSet<String>,
    unhandled_step_failures: Vec<UnhandledStepFailure>,
    log: RunLog,
    trace: WorkflowStepTrace,
    kept: TextRoom,
    memory: RunMemory,
    log_record: WorkflowLogRecord,
    final_status: WorkflowStatus,
    suspended: bool,
}

/// A setting of a step as the step gets it.
struct FilledSetting<'s> {
    id: &'s str,
    name: &'s str,
    /// Its value, or why it has none.
    filled: Result<JsValue, UnusableArgument>,
    /// The references that came out as they went in, and what to look at for them.
    unresolved: Vec<String>,
    what_to_check: String,
    /// The references that came through empty, each with what to add for it.
    empty: Vec<(Option<String>, String)>,
}

impl WorkflowEngine {
    pub(super) async fn run_request(
        &self,
        req: ExecuteWorkflowRequest,
        job: RunJob,
        seen: &mut RunSeen,
    ) -> Result<WorkflowLogRecord, WorkflowError> {
        let now = Utc::now();
        let started_instant = Instant::now();
        let workflow = self
            .store
            .get_workflow(&req.workflow_id)
            .await?
            .ok_or_else(|| WorkflowError::NotFound("Workflow not found".to_string()))?;
        seen.workflow_name.clone_from(&workflow.name);

        // The cycle, depth and Run As rules, met again by a queued child.
        assert_run_may_start(&req, &workflow)?;

        let log_id = req
            .workflow_log_id
            .clone()
            .unwrap_or_else(|| Uuid::now_v7().to_string());
        let existing_log = self.store.get_log(&log_id).await?;

        let (resume, existing_log) = match self
            .check_preflight(
                (&req, job),
                &workflow,
                existing_log,
                now,
                &mut seen.is_cancelled,
            )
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

        let ran = caught(async {
            let run = state.prepare().await?;
            state.run_steps(&run).await
        })
        .await
        .unwrap_or_else(|panicked| Err(own_fault(&state.log_id, &panicked)));
        if let Err(err) = ran {
            state.fail(&err);
        }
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
        // (QueueWorkflow refuses everything else before a run exists). A run
        // with a row was let in while its workflow was on, and runs.
        // Checked before blocked-project and trial gates so an archived or
        // turned-off workflow gives its own answer first (RunWorkflow.ts).
        let is_let_in = existing_log.is_some() || req.is_test_run || is_resume;
        if cancellation.is_none() && !workflow.is_enabled && !is_let_in {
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
            let mut written = RunLog::going_on(&log.logs, self.config.max_log_chars);
            written.say(now, &message, &[]);
            log.logs = written.text(&[]);
            log.step_trace.run_error_message = Some(message);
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
        // The run's job ends soon after what the server lets a run take: a request may ask for
        // less time, never for more.
        let longest_ms = engine.config.workflow_timeout_ms;
        let asked_ms = req.timeout_ms.unwrap_or(longest_ms);
        let timeout_ms = asked_ms.min(longest_ms).max(1);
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
        let mut sensitive_values = SensitiveValues::new();
        sensitive_values.carry_secrets(&secrets);
        let hidden = texts_to_hide(&secrets, &sensitive_values);
        let log = RunLog::going_on(
            waited.map_or("", |l| l.logs.as_str()),
            engine.config.max_log_chars,
        );
        let mut trace = waited.map(|l| l.step_trace.clone()).unwrap_or_default();
        // Said before anything can stop the run: it says nothing of how the workflow does.
        if let Some(only) = &req.run_only_component_id {
            trace.single_step_component_id = Some(only.clone());
        }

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
            step_trace: trace.clone(),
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
            waited_at: None,
            resume,
            withhold_global,
            variables,
            storage,
            secrets,
            sensitive_values,
            hidden,
            pending_stack: VecDeque::new(),
            executed_components: HashSet::new(),
            unhandled_step_failures: Vec::new(),
            log,
            trace,
            kept: TextRoom::of_megabytes(engine.config.max_values_mb),
            memory: RunMemory::of(engine.config.shared_memory),
            log_record,
            final_status: WorkflowStatus::Success,
            suspended: false,
        })
    }

    /// Gets the run ready for its first step: as what it acts, what this server knows of its
    /// steps, and where it starts.
    async fn prepare(&mut self) -> Result<RunSteps<'a>, WorkflowError> {
        if let Some(resume) = &self.resume {
            if self.req.record_trigger_chain.is_empty() {
                self.req.record_trigger_chain = resume.record_trigger_chain.clone();
            }
            if !self.req.fail_on_unresolved_references && resume.fail_on_unresolved_references {
                self.req.fail_on_unresolved_references = true;
            }
        }
        if !self.is_resume {
            if self.req.is_dry_run {
                self.say(DRY_RUN_STARTED_LINE);
            }
            let started_by = self.log_record.started_by_user_id.as_deref();
            let store = self.engine.store.as_ref();
            if let Some(line) = test_run_line(store, self.req.is_test_run, started_by).await {
                self.say(&line);
            }
        }
        let principal = self.resolve_run_principal().await?;
        let by_id = self.known_steps()?;
        self.seed_initial_queue(&by_id)?;
        self.hold_what_is_kept().await?;
        Ok(RunSteps {
            by_id,
            child_invoker: self.build_child_invoker(&principal),
            principal,
        })
    }

    /// Every step with its component (`makeRunStack`). One whose component this server does not
    /// know stops the run before any step of it runs.
    fn known_steps(&self) -> Result<HashMap<String, RunStep<'a>>, WorkflowError> {
        let registry = &self.engine.registry;
        let nodes = self.workflow.graph.nodes.iter();
        nodes
            .map(|node| {
                let component = catalog::component(&node.component_id);
                let known = registry.get(&node.component_id).zip(component);
                let (desc, component) = known.ok_or_else(|| {
                    WorkflowError::BadData(format!("Metadata not found for {}", node.component_id))
                })?;
                let step = RunStep {
                    node: node.clone(),
                    desc,
                    component,
                };
                Ok((node.id.clone(), step))
            })
            .collect()
    }

    /// Where the run starts, or goes on after its wait.
    fn seed_initial_queue(
        &mut self,
        steps: &HashMap<String, RunStep<'_>>,
    ) -> Result<(), WorkflowError> {
        if let Some(resume) = self.resume.take() {
            if self.req.run_only_component_id.is_none() {
                self.req.run_only_component_id = self.trace.single_step_component_id.clone();
            }
            self.pending_stack = resume.pending_stack;
            // A step that waits to run again was the last to run, and is the next. After any other,
            // as Sleep, the next has not run yet.
            let last = self.trace.last().map(|step| &step.node_id);
            let next = self.pending_stack.front();
            self.waited_at = next.filter(|next| Some(*next) == last).cloned();
            self.executed_components = resume.executed_components.into_iter().collect();
            self.unhandled_step_failures = resume.unhandled_step_failures;
            for (node_id, returned) in resume.component_return_values {
                self.take_outputs(node_id, returned, steps)?;
            }
            return Ok(());
        }
        let first = match &self.req.run_only_component_id {
            Some(only) if steps.contains_key(only) => only,
            Some(only) => {
                return Err(WorkflowError::BadData(format!(
                    "Cannot run step {only}: there is no step with that id in this workflow."
                )))
            }
            None => match self.workflow.graph.trigger_node() {
                Some(trigger) => &trigger.id,
                // A run starts at its trigger; without one, nothing runs.
                None => return Err(WorkflowError::BadData(NO_STEPS_TO_RUN_MESSAGE.to_string())),
            },
        };
        self.pending_stack.push_back(first.clone());
        // Outputs of earlier steps pinned for this run (`pinnedStepOutputs`), whether it tests
        // one step or all: only objects, as Node takes them.
        let mut pinned = Vec::new();
        for (node_id, returned) in std::mem::take(&mut self.req.pinned_step_outputs) {
            if returned.as_object().is_some() {
                pinned.push(node_id.clone());
                self.take_outputs(node_id, returned, steps)?;
            }
        }
        if !pinned.is_empty() {
            let pinned = pinned.join(", ");
            self.say(&format!(
                "Using pinned upstream outputs for steps: {pinned}."
            ));
        }
        Ok(())
    }

    /// Takes what a step returned before this run, or before it waited, for the steps to come.
    /// What its component marks sensitive stays so.
    fn take_outputs(
        &mut self,
        node_id: String,
        returned: JsValue,
        steps: &HashMap<String, RunStep<'_>>,
    ) -> Result<(), WorkflowError> {
        self.count_kept(&returned, 0)?;
        if let Some(step) = steps.get(&node_id) {
            self.carry_sensitive(step.desc, &returned);
        }
        self.storage.components.insert(node_id, returned);
        Ok(())
    }

    /// The record-trigger workflow chain carried by writes and child calls from this run: the
    /// incoming chain plus this workflow's id, bounded so malformed payloads cannot grow unbounded.
    fn next_record_trigger_chain(&self) -> Vec<String> {
        let mut chain = self.req.record_trigger_chain.clone();
        if chain.len() > MAX_RECORD_TRIGGER_CHAIN_DEPTH {
            chain.truncate(MAX_RECORD_TRIGGER_CHAIN_DEPTH);
        }
        chain.push(self.workflow.id.to_ascii_lowercase());
        chain
    }

    /// What starts the workflow a Run Workflow step names, with what the run of `principal`
    /// acts as.
    fn build_child_invoker(&self, principal: &RunPrincipal) -> Arc<dyn ChildWorkflowInvoker> {
        let mut next_call_chain = self.req.call_chain.clone();
        next_call_chain.push(self.workflow.id.clone());
        Arc::new(EngineChildInvoker {
            parent_project_id: self.workflow.project_id.clone(),
            caller_run_as: (principal.grant.as_ref())
                .map(RunAsGrant::runs_as)
                .unwrap_or_default(),
            call_chain: next_call_chain,
            record_trigger_chain: self.next_record_trigger_chain(),
            store: Arc::clone(&self.engine.store),
            queue: Arc::clone(&self.engine.queue),
        })
    }

    /// Resolves Run-As authority grant (`WorkflowRunAsAuthority.resolveForRun`), run-as audit
    /// metadata (`WorkflowPrincipal.getRunAsAudit`), and the project's billing plan + unpaid
    /// subscription standing (`CallerPlan.withPlan`).
    async fn resolve_run_principal(&mut self) -> Result<RunPrincipal, WorkflowError> {
        let store = &self.engine.store;
        let resolved_grant = store.resolve_run_as_grant(&self.workflow).await?;
        let run_as_audit = resolved_grant.audit();
        // Record resolved Run-As & giver audit columns on the run's WorkflowLog
        // (`RunWorkflow.recordStartupAndRunAs`, #9695 / #9765).
        self.log_record.run_as = resolved_grant.runs_as();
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
            self.say(&run_as::run_line(resolved_grant.run_as, &run_as_audit));
            store.save_log(self.log_record.clone()).await?;
        }

        let resolved_plan = store
            .resolve_project_plan(&self.workflow.project_id)
            .await?;
        let (plan, is_subscription_unpaid) = match resolved_plan {
            Some(project_plan) => (Some(project_plan.plan), project_plan.is_subscription_unpaid),
            None => (None, false),
        };

        Ok(RunPrincipal {
            project_id: self.workflow.project_id.clone(),
            workflow_id: self.workflow.id.clone(),
            workflow_name: Some(self.workflow.name.clone()),
            run_as: self.workflow.run_as.clone(),
            grant: Some(resolved_grant),
            plan,
            is_subscription_unpaid,
            record_trigger_chain: self.next_record_trigger_chain(),
        })
    }

    /// Runs the steps, each after those that lead to it, until none is left or the run waits. An
    /// error is why it stopped before.
    async fn run_steps(&mut self, run: &RunSteps<'_>) -> Result<(), WorkflowError> {
        while let Some(node_id) = self.pending_stack.pop_front() {
            self.run_next(&node_id, run).await?;
            if self.suspended {
                break;
            }
        }
        Ok(())
    }

    /// Runs the step `node_id`, writes down what it did, and queues what comes after it.
    async fn run_next(&mut self, node_id: &str, run: &RunSteps<'_>) -> Result<(), WorkflowError> {
        self.assert_time_is_left()?;
        // A step that waited to run again (`RequestApproval`) is not among the executed.
        if self.executed_components.contains(node_id) {
            return Err(WorkflowError::CyclicWorkflow(format!(
                "Cyclic Workflow Detected. Cannot execute {node_id} when it has already been executed."
            )));
        }
        self.say(&format!("Executing Component: {node_id}"));
        let step = run.by_id.get(node_id).ok_or_else(|| {
            WorkflowError::BadData(format!("Component with ID {node_id} not found."))
        })?;

        let mut entry = self.entry_of(step);
        let ran = caught(self.run_step(step, run, &mut entry))
            .await
            .unwrap_or_else(|panicked| Err(own_fault(&self.log_id, &panicked)));
        let left_by = entry.executed_port_title.clone();
        self.record(entry, ran.as_ref().err());
        let (outcome, returned) = ran?;
        self.assert_time_is_left()?;
        self.say(&format!("Completed Execution Component: {node_id}"));
        self.say("Data Returned");
        self.say_values(&returned);
        let left_by = left_by.as_deref().unwrap_or("<None>");
        self.say(&format!("Executing Port: {left_by}"));

        // RequestApproval waits to run this step again; any other step is done, and the run goes
        // on along its port.
        if outcome.reenter_current_component_on_resume && outcome.suspend_for_ms.is_some() {
            self.pending_stack.push_front(node_id.to_string());
        } else {
            self.executed_components.insert(node_id.to_string());
            let returned = outcome.return_values;
            self.storage
                .components
                .insert(node_id.to_string(), returned);
            self.queue_steps_after(step, &outcome.execute_port);
        }
        drop(returned);
        // A step that sleeps suspends the run only when something is left to run after it.
        match outcome.suspend_for_ms {
            Some(ms) if !self.pending_stack.is_empty() => self.suspend_run(ms).await,
            _ => self.hold_what_is_kept().await,
        }
    }

    /// Runs `step` with its settings filled in. `entry` is told what it was given and by which
    /// output it left. Answers what it came to, and what it returned as the run may write it.
    async fn run_step(
        &mut self,
        step: &RunStep<'_>,
        run: &RunSteps<'_>,
        entry: &mut WorkflowStepTraceEntry,
    ) -> Result<(ComponentRunOutcome, JsValue), WorkflowError> {
        self.refresh_tokens(step, entry).await?;
        let settings = JsValue::from(self.settings_of(step, entry).await?);
        if self.sensitive_values.carry_texts_of_secrets(&settings) {
            self.hide_all_known();
        }
        let shown = self.shown(&settings, &step.hidden_settings());
        self.say("Component Args:");
        self.say_values(&shown);
        self.say(&format!("Component Logs: {}", step.node.id));
        entry.arguments = kept_values(&shown).0;
        drop(shown);

        let none = JsObject::new();
        let settings = settings.as_object().unwrap_or(&none);
        let mut step_log = StepLog::default();
        entry.started_at = Utc::now();
        let ran = self
            .execute_or_simulate_step(step, run, settings, &mut step_log)
            .await;
        self.leave_out_waits();
        for (at, line) in step_log.timed() {
            self.log.say(at, line, &self.hidden);
        }
        let outcome = ran?;
        self.count_kept(
            &outcome.return_values,
            step_log.iter().map(String::len).sum(),
        )?;

        self.carry_sensitive(step.desc, &outcome.return_values);
        let returned = self.shown(
            &outcome.return_values,
            &names(&step.desc.sensitive_return_value_ids),
        );
        (entry.return_values, entry.return_value_samples) = kept_values(&returned);
        self.record_port(step, run, entry, &outcome, settings);
        Ok((outcome, returned))
    }

    fn assert_time_is_left(&self) -> Result<(), WorkflowError> {
        if Instant::now() < self.deadline {
            return Ok(());
        }
        let timeout_ms = self.timeout_ms;
        Err(WorkflowError::Timeout(format!(
            "Workflow execution time was more than {timeout_ms}ms and workflow timed-out."
        )))
    }

    /// Counts what a step returned, and the bytes that it logged, to what the run keeps.
    fn count_kept(&self, returned: &JsValue, logged: usize) -> Result<(), WorkflowError> {
        self.kept
            .take(logged)
            .and_then(|()| self.kept.take_value(returned))
            .map_err(|_| {
                let max_mb = self.engine.config.max_values_mb;
                WorkflowError::BadData(format!(
                    "What the steps of this run returned and logged takes more than {max_mb} MB of memory. Let them return less, such as fewer records at a time."
                ))
            })
    }

    /// Has the run hold what it keeps of its steps until now, and no more.
    async fn hold_what_is_kept(&mut self) -> Result<(), WorkflowError> {
        let held = self.memory.keep(self.kept.taken()).await;
        self.leave_out_waits();
        held
    }

    /// While it waits for memory, the time of the run stands still.
    fn leave_out_waits(&mut self) {
        let waited = self.memory.take_waited();
        self.deadline += waited;
        if waited >= Duration::from_secs(1) {
            let seconds = waited.as_secs();
            self.say(&format!(
                "The run waited {seconds} seconds for memory that other runs held."
            ));
        }
    }

    /// Gets an OAuth 2.0 access token for each variable the step's settings name whose own will not
    /// do any more (`refreshOAuthVariablesUsedByComponent`). A trigger's payload is not read for
    /// them.
    async fn refresh_tokens(
        &mut self,
        step: &RunStep<'_>,
        entry: &mut WorkflowStepTraceEntry,
    ) -> Result<(), WorkflowError> {
        let refreshed = refresh_referenced_oauth_variables(
            &step.node.arguments,
            &mut self.variables,
            &mut self.storage,
            self.withhold_global,
            self.engine.oauth_refresher.as_ref(),
            self.now,
            self.deadline.into_std(),
        )
        .await?;
        if !refreshed.new_secrets.is_empty() {
            self.sensitive_values.carry_secrets(&refreshed.new_secrets);
            self.secrets.extend(refreshed.new_secrets);
            self.hide_all_known();
        }
        for line in &refreshed.logs {
            self.say(line);
        }
        let warnings = refreshed.warnings.into_iter();
        entry
            .warnings
            .extend(warnings.map(WorkflowStepTraceWarning::saying));
        Ok(())
    }

    /// Writes down what is wrong with `references` in the setting `id` of a step, in the log and
    /// on the step (`logStepWarning`).
    fn warn_about(
        &mut self,
        id: &str,
        message: &str,
        references: Vec<String>,
        entry: &mut WorkflowStepTraceEntry,
    ) {
        self.say(&format!("Warning: {message}"));
        entry.warnings.push(WorkflowStepTraceWarning {
            message: message.to_string(),
            argument_id: Some(id.to_string()),
            unresolved_references: references,
        });
    }

    /// What a step runs with (`getComponentArguments`): each of its component's settings that has
    /// a value, with its references filled in. What is noticed on the way goes on `entry`.
    async fn settings_of(
        &mut self,
        step: &RunStep<'_>,
        entry: &mut WorkflowStepTraceEntry,
    ) -> Result<JsObject, WorkflowError> {
        let RunStep { node, desc, .. } = step;
        let storage = self.storage.to_json_object();
        let most_mb = self.engine.config.max_settings_mb;
        let fill = |room: &TextRoom| self.fill_settings(step, &storage, room);
        let all_filled = self.memory.make(most_mb, fill).await;
        self.leave_out_waits();
        drop(storage);
        let mut settings = JsObject::new();
        for setting in all_filled? {
            let FilledSetting {
                id,
                name,
                filled,
                unresolved,
                what_to_check,
                empty,
            } = setting;
            // `logUnresolvedReferences`: a reference that came out as it went in was left as
            // literal text, which the run says out loud, and which fails the step when the run
            // asked for that.
            if !unresolved.is_empty() {
                let message = format!(
                    "{} in \"{name}\" did not resolve to anything and was left as literal text. {what_to_check}",
                    unresolved.join(", ")
                );
                self.warn_about(id, &message, unresolved, entry);
                if self.req.fail_on_unresolved_references {
                    return Err(WorkflowError::BadData(message));
                }
            }
            // `logEmptyReferences`: a field that its step does not pass on is a mistake in the
            // workflow. Otherwise the record has nothing there, which is no news on every run.
            for (what_to_add, path) in empty {
                let reference = format!("{{{{{path}}}}}");
                if let Some(what_to_add) = what_to_add {
                    let message =
                        format!("{reference} in \"{name}\" came through empty: {what_to_add}");
                    self.warn_about(id, &message, vec![reference], entry);
                } else {
                    self.say(&format!(
                        "{reference} in \"{name}\" has no value in this run, so it came through empty."
                    ));
                }
            }

            let value = filled.map_err(|unusable| {
                WorkflowError::BadData(match unusable {
                    UnusableArgument::Unreadable(unreadable) => {
                        let mut sensitive = desc.sensitive_argument_ids.iter();
                        let is_sensitive = sensitive.any(|hidden| hidden == id);
                        unreadable_argument_message(id, is_sensitive, &unreadable)
                    }
                    UnusableArgument::TooLong(too_long) => format!(
                        "Setting \"{name}\" cannot be filled in: with the values they name, the settings of this step come to {too_long}. Name less in them, such as one field in place of a whole record."
                    ),
                })
            })?;
            settings.insert(id.to_string(), value);
        }
        // A trigger's values are handed to it as they came, over its own settings: they are never
        // read as templates. Which fields of its record it passes on, its own settings say alone:
        // whoever starts the run may not be allowed to read the others.
        if node.is_trigger {
            let is_on_a_record = desc.table_name.is_some();
            if let JsValue::Object(values) = std::mem::take(&mut self.req.data) {
                for (id, value) in values {
                    if !is_on_a_record || !matches!(id.as_str(), "select" | "listen-on") {
                        settings.insert(id, value);
                    }
                }
            }
        }
        Ok(settings)
    }

    /// Each setting of a step that has a value, with its references filled in. All of them share
    /// `room`.
    fn fill_settings<'s>(
        &self,
        step: &'s RunStep<'_>,
        storage: &JsObject,
        room: &TextRoom,
    ) -> Vec<FilledSetting<'s>> {
        let known = step.component.arguments.iter();
        let known = known.map(|of| (of.id.as_str(), of.name.as_str()));
        let others = step.unknown_settings().map(|id| (id.as_str(), id.as_str()));
        let mut settings = Vec::new();
        for (id, name) in known.chain(others) {
            let written = step.node.arguments.get(id);
            let Some(written) = written.filter(|value| !value.is_null() && *value != "") else {
                continue;
            };
            let is_json = step.desc.json_argument_ids.iter().any(|json| json == id);
            let fields = RecordFields::new(&self.workflow.graph, &self.storage.components);
            let is_empty = |written: &str, path: &str| fields.is_empty(written, path);
            let takes_empty = step.desc.takes_empty_values(id);
            let mut empty = takes_empty.then(|| EmptyValueOptions::new(&is_empty));
            let filled = if step.desc.reads_json_text(id, &step.node.arguments) {
                TemplateEngine::render_json_text(storage, written, empty.as_mut(), room)
            } else {
                TemplateEngine::render_value(storage, written, is_json, empty.as_mut(), room)
            };
            let empty = each_once(empty.into_iter().flat_map(|of| of.recorded_empty_paths));
            let empty = empty
                .into_iter()
                .map(|path| (fields.what_to_add(&path), path))
                .collect();
            let unresolved = match &filled {
                Ok(value) => unresolved_references(written, value),
                Err(UnusableArgument::Unreadable(unreadable)) => {
                    unresolved_references(written, &JsValue::from(unreadable.text.as_str()))
                }
                Err(UnusableArgument::TooLong(_)) => Vec::new(),
            };
            let what_to_check = if unresolved.is_empty() {
                String::new()
            } else {
                fields.what_to_check(&unresolved)
            };
            settings.push(FilledSetting {
                id,
                name,
                filled,
                unresolved,
                what_to_check,
                empty,
            });
        }
        settings
    }

    async fn execute_or_simulate_step(
        &self,
        step: &RunStep<'_>,
        run: &RunSteps<'_>,
        resolved_args: &JsObject,
        step_logs: &mut StepLog,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let RunStep { node, desc, .. } = step;
        let remaining_ms = self
            .deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;

        // A dry run runs the steps without side effects; any other step is
        // not run, and the run says what it would have done and goes on
        // (Node's `simulateDryRunComponent`).
        if self.req.is_dry_run && !desc.is_dry_run_executable {
            let summary = format!("[Dry run] Would execute {} ({})", desc.title, node.id);
            step_logs.push(format!(
                "{summary} — skipped external side effect in dry-run mode."
            ));
            let shown =
                redact_sensitive_fields(&resolved_args.clone().into(), &step.hidden_settings());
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
            is_resume: self.waited_at.as_ref() == Some(&node.id),
            started_by_user_id: self.log_record.started_by_user_id.as_deref(),
            remaining_workflow_ms: remaining_ms,
            script_timeout_ms: self.engine.config.script_timeout_ms,
            configured_arguments: Some(&node.arguments),
            now: Utc::now(),
            ssrf_policy: &self.engine.config.ssrf_policy,
            dns_lookup: Arc::clone(&self.engine.dns_lookup),
            sandbox_http_bridge: self.engine.sandbox_http_bridge.clone(),
            sandbox_runner: &self.engine.sandbox_runner,
            principal: &run.principal,
            model_store: Arc::clone(&self.engine.model_store),
            approval_store: Arc::clone(&self.engine.approval_store),
            integration_backend: Arc::clone(&self.engine.integration_backend),
            child_invoker: Arc::clone(&run.child_invoker),
            logs: step_logs,
            memory: &self.memory,
        };
        let component_started = std::time::Instant::now();
        let ran = self
            .engine
            .registry
            .execute(&node.component_id, resolved_args, &mut run_ctx)
            .await;
        count_workflow_component(&node.component_id, &ran, component_started);
        ran
    }

    /// Queues the steps that output `port` leads to, each once. A step that failed with nothing
    /// connected to its Error output fails the run in the end; what else is queued still runs.
    fn queue_steps_after(&mut self, step: &RunStep<'_>, port: &str) {
        // A test of one step runs nothing after it (Node takes its ports away), so a failure there
        // is not handled.
        let next = match self.req.run_only_component_id {
            Some(_) => Vec::new(),
            None => self.workflow.graph.outgoing_targets(&step.node.id, port),
        };
        if port == ERROR_PORT && next.is_empty() {
            self.unhandled_step_failures.push(UnhandledStepFailure {
                node_id: step.node.id.clone(),
                title: step.component.title.clone(),
            });
        }
        for node_id in next {
            if !self.pending_stack.contains(&node_id) {
                self.pending_stack.push_back(node_id);
            }
        }
    }

    /// Puts the run away until `suspend_ms` are over, and queues the job that goes on with it.
    async fn suspend_run(&mut self, suspend_ms: u64) -> Result<(), WorkflowError> {
        self.say(&format!(
            "Workflow suspended for {suspend_ms}ms. It will resume automatically."
        ));
        // Build durable ResumeState — NEVER contains variables, secrets, or OAuth tokens!
        let resume_state = ResumeState {
            pending_stack: self.pending_stack.clone(),
            executed_components: self.executed_components.iter().cloned().collect(),
            component_return_values: self.storage.components.clone(),
            unhandled_step_failures: self.unhandled_step_failures.clone(),
            record_trigger_chain: self.req.record_trigger_chain.clone(),
            fail_on_unresolved_references: self.req.fail_on_unresolved_references,
        };
        let resume_data = resume_state.to_bounded_json(self.engine.config.max_resume_data_bytes)?;

        self.write_down();
        let now = Utc::now();
        self.log_record.workflow_status = WorkflowStatus::Waiting;
        self.log_record.resume_data = Some(resume_data);
        self.log_record.resume_at = Some(now + chrono::Duration::milliseconds(suspend_ms as i64));
        self.log_record.updated_at = now;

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
                    record_trigger_chain: self.req.record_trigger_chain.clone(),
                    run_only_component_id: self.req.run_only_component_id.clone(),
                    pinned_step_outputs: BTreeMap::new(),
                    resume_state: None,
                    started_by_user_id: self.log_record.started_by_user_id.clone(),
                    caller_run_as: self.req.caller_run_as.clone(),
                    timeout_ms: self.req.timeout_ms,
                    fail_on_unresolved_references: self.req.fail_on_unresolved_references,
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
        self.suspended = true;
        Ok(())
    }

    async fn finalize_and_save(mut self) -> Result<WorkflowLogRecord, WorkflowError> {
        if self.suspended {
            return Ok(self.log_record);
        }
        if self.final_status == WorkflowStatus::Success && !self.unhandled_step_failures.is_empty()
        {
            self.say(&UnhandledStepFailure::log_line(
                &self.unhandled_step_failures,
            ));
            self.final_status = WorkflowStatus::Error;
        }
        self.write_down();
        let now = Utc::now();
        self.log_record.workflow_status = self.final_status;
        self.log_record.updated_at = now;
        self.log_record.resume_data = None;
        self.log_record.resume_at = None;
        self.log_record.completed_at = Some(now);
        self.engine.store.save_log(self.log_record.clone()).await?;
        Ok(self.log_record)
    }
}

/// What ends the run `log_id` when OneUptime's own code fails in it, or in a step of it.
fn own_fault(log_id: &str, panicked: &Panicked) -> WorkflowError {
    tracing::error!(
        "The workflow run {log_id} failed: {}",
        panicked.with_place()
    );
    WorkflowError::Internal(ENDED_ON_OWN_FAULT.to_string())
}

fn names(ids: &[String]) -> Vec<&str> {
    ids.iter().map(String::as_str).collect()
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
