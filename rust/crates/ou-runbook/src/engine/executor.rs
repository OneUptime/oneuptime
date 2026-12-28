use super::*;
use ou_model_hooks::runbook_execution::run_started_by;
use ou_model_hooks::runbook_starter::{
    runbook_name_snapshot, start_runbook_execution_tx, NewRunbookExecution, RunbookStartError,
    RUNBOOK_RUN_NOT_QUEUED_REASON, RUNBOOK_STUCK_AFTER_MINUTES,
};

/// What a person is told whose action came too late: the run went on, or somebody else acted.
pub(super) const RUN_CHANGED_MESSAGE: &str = "This execution changed while your request was being handled, so nothing was updated. Someone may have just acted on it: refresh and try again.";

impl RunbookExecutionEngine {
    /// Creates a new engine with custom queue and worker step executor.
    pub fn new(
        queue: Arc<dyn RunbookQueueDispatcher>,
        worker_executor: Arc<dyn WorkerStepExecutor>,
    ) -> Self {
        let (pending_job_tx, _) = tokio::sync::broadcast::channel(1024);
        Self {
            runbooks: RwLock::new(HashMap::new()),
            executions: RwLock::new(HashMap::new()),
            jobs: RwLock::new(HashMap::new()),
            linked_record_projects: RwLock::new(HashMap::new()),
            runbook_variables: RwLock::new(HashMap::new()),
            records: RwLock::new(None),
            job_claimers: RwLock::new(HashMap::new()),
            pg_store: RwLock::new(None),
            pending_job_tx,
            kill_switch: Arc::new(AiCommandKillSwitch::new()),
            ai_quotas: Arc::new(HourlyAiQuotaTracker::new()),
            queue,
            worker_executor,
        }
    }

    /// Broadcast sender shared with `RunnerJobWaiter` so both in-process job enqueues and
    /// cross-replica Valkey pub/sub messages wake waiting long-pollers on one channel.
    pub(crate) fn pending_job_sender(&self) -> tokio::sync::broadcast::Sender<String> {
        self.pending_job_tx.clone()
    }

    /// Broadcasts the wake scope(s) for a newly pending job.
    pub(super) fn notify_pending_job(&self, job: &RunnerJob) {
        if job.status != RunnerJobStatus::Pending {
            return;
        }
        let scope = if let Some(id) = job.kubernetes_ai_agent_id {
            format!("k8s-agent:{id}")
        } else if let Some(id) = job.resource_ai_agent_id {
            format!("resource-agent:{id}")
        } else if let Some(id) = job.runner_id {
            format!("runner:{id}")
        } else {
            "global".to_string()
        };
        let _ = self.pending_job_tx.send(scope);
    }

    /// Creates a new engine backed by `InMemoryRunbookQueue` and `DefaultWorkerStepExecutor`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory() -> (Self, Arc<InMemoryRunbookQueue>) {
        let queue = Arc::new(InMemoryRunbookQueue::new());
        let engine = Self::new(
            queue.clone(),
            Arc::new(DefaultWorkerStepExecutor::default()),
        );
        (engine, queue)
    }

    /// Attaches a [`PgRunbookStore`] to this engine so `start_execution` writes
    /// before enqueueing and `run_execution` detects cross-replica cancellations.
    pub fn with_pg_store(self, store: Arc<PgRunbookStore>) -> Self {
        *self.pg_store.write() = Some(store);
        self
    }

    /// Attaches or replaces the backing [`PgRunbookStore`] on a shared engine instance.
    pub fn set_pg_store(&self, store: Arc<PgRunbookStore>) {
        *self.pg_store.write() = Some(store);
    }

    pub(super) async fn build_http_step_context(
        &self,
        exec: &RunbookExecution,
        step: &RunbookStep,
    ) -> HttpStepExecutionContext {
        let refs = get_http_step_variable_references(&step.payload);
        let (variable_records, variable_load_error) = if refs.is_empty() {
            (Vec::new(), None)
        } else if let Some(pg) = self.attached_pg_store() {
            match pg
                .load_runbook_variables(exec.project_id, Some(exec.runbook_id), &refs)
                .await
            {
                Ok(records) => (records, None),
                Err(err) => {
                    tracing::error!(
                        project_id = %exec.project_id,
                        runbook_id = %exec.runbook_id,
                        error = %err,
                        "HttpRequest step: could not read its variables"
                    );
                    (Vec::new(), Some(err.to_string()))
                }
            }
        } else {
            (
                self.get_runbook_variables_for_project(exec.project_id),
                None,
            )
        };
        HttpStepExecutionContext {
            project_id: exec.project_id,
            runbook_id: exec.runbook_id,
            variable_records,
            variable_load_error,
        }
    }

    pub(super) fn attached_pg_store(&self) -> Option<Arc<PgRunbookStore>> {
        self.pg_store.read().clone()
    }

    /// Registers or updates a runbook definition.
    pub fn upsert_runbook(&self, runbook: Runbook) {
        self.runbooks.write().insert(runbook.id, runbook);
    }

    /// Reads a runbook by ID.
    pub fn get_runbook(&self, runbook_id: Uuid) -> Option<Runbook> {
        self.runbooks.read().get(&runbook_id).cloned()
    }

    /// Forgets a runbook that was deleted: nothing starts it from here any more.
    pub fn forget_runbook(&self, runbook_id: Uuid) {
        self.runbooks.write().remove(&runbook_id);
    }

    /// Registers ownership of a linked incident, alert, or scheduled maintenance record.
    pub fn register_linked_record(&self, record_id: Uuid, project_id: Uuid) {
        self.linked_record_projects
            .write()
            .insert(record_id, project_id);
    }

    /// Registers or updates a `RunbookVariable` record (global or runbook-scoped, plain or secret,
    /// with per-Runner ACLs) in the in-memory store.
    #[cfg(any(test, feature = "testkit"))]
    pub fn upsert_runbook_variable(&self, variable: RunbookVariableRecord) {
        self.runbook_variables.write().insert(variable.id, variable);
    }

    /// Returns all `RunbookVariable` records belonging to `project_id`.
    pub fn get_runbook_variables_for_project(
        &self,
        project_id: Uuid,
    ) -> Vec<RunbookVariableRecord> {
        self.runbook_variables
            .read()
            .values()
            .filter(|v| v.project_id == project_id)
            .cloned()
            .collect()
    }

    /// Resolves the `runbook_id` of `execution_id` when it belongs to `project_id`.
    pub fn get_execution_runbook_id(&self, execution_id: Uuid, project_id: Uuid) -> Option<Uuid> {
        self.executions
            .read()
            .get(&execution_id)
            .filter(|exec| exec.project_id == project_id)
            .map(|exec| exec.runbook_id)
    }

    /// Replaces the ephemeral secret values recorded on an in-flight job for server-side
    /// output double-redaction.
    pub fn set_job_resolved_secrets(&self, job_id: Uuid, secret_values: Vec<String>) {
        if let Some(job) = self.jobs.write().get_mut(&job_id) {
            job.resolved_secret_values = secret_values;
        }
    }

    /// Reads an execution by ID.
    pub fn get_execution(&self, execution_id: Uuid) -> Option<RunbookExecution> {
        self.executions.read().get(&execution_id).cloned()
    }

    /// Inserts or updates a `RunbookExecution` (used when hydrating from PostgreSQL).
    pub fn upsert_execution(&self, execution: RunbookExecution) {
        self.executions.write().insert(execution.id, execution);
    }

    /// Reads a `RunnerJob` by ID.
    pub fn get_job(&self, job_id: Uuid) -> Option<RunnerJob> {
        self.jobs.read().get(&job_id).cloned()
    }

    /// Inserts or updates a `RunnerJob` and its optional claiming agent ID (used when
    /// hydrating from PostgreSQL).
    pub fn upsert_job(&self, job: RunnerJob, assigned_agent_id: Option<Uuid>) {
        let job_id = job.job_id;
        let is_pending = job.status == RunnerJobStatus::Pending;
        if is_pending {
            self.notify_pending_job(&job);
        }
        self.jobs.write().insert(job_id, job);
        if let Some(agent_id) = assigned_agent_id {
            self.job_claimers.write().insert(job_id, agent_id);
        }
    }

    /// Counts active runs started by webhook for a runbook (for `RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS`).
    pub fn count_active_webhook_runs(&self, runbook_id: Uuid) -> usize {
        self.executions
            .read()
            .values()
            .filter(|e| {
                e.runbook_id == runbook_id
                    && e.trigger_type == Some(RunbookTriggerType::Webhook)
                    && e.status.is_active()
            })
            .count()
    }

    /// Updates a runbook's webhook secret key.
    pub fn set_webhook_secret(
        &self,
        runbook_id: Uuid,
        project_id: Uuid,
        new_secret: String,
    ) -> Result<String, EngineError> {
        let mut guard = self.runbooks.write();
        let rb = guard
            .get_mut(&runbook_id)
            .ok_or(EngineError::RunbookNotFound)?;
        if rb.project_id != project_id {
            return Err(EngineError::ProjectMismatch);
        }
        rb.webhook_secret_key = Some(new_secret.clone());
        Ok(new_secret)
    }

    /// [`start_execution_by`](Self::start_execution_by) for the person the request names, or for
    /// OneUptime itself where it names no one.
    pub async fn start_execution(
        &self,
        req: StartRunbookRequest,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let by = run_started_by(req.triggered_by_user_id);
        self.start_execution_by(req, &by, now).await
    }

    /// Validates project ownership, inputs, and runbook state, then creates a `Scheduled`
    /// execution, tells the audit log that `by` started it, and dispatches it onto the `Runbook`
    /// queue.
    pub async fn start_execution_by(
        &self,
        req: StartRunbookRequest,
        by: &InteractionProps,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let runbook = self
            .runbooks
            .read()
            .get(&req.runbook_id)
            .cloned()
            .ok_or(EngineError::RunbookNotFound)?;

        if runbook.project_id != req.project_id {
            return Err(EngineError::ProjectMismatch);
        }
        if !runbook.is_enabled {
            return Err(EngineError::RunbookDisabled);
        }
        if runbook.steps.is_empty() {
            return Err(EngineError::NoSteps);
        }

        // Verify linked incident / alert / scheduled maintenance belongs to the same project.
        for (kind, linked_id) in [
            ("Incident", req.incident_id),
            ("Alert", req.alert_id),
            ("Scheduled Maintenance", req.scheduled_maintenance_id),
        ] {
            let Some(linked_id) = linked_id else { continue };
            let owner = self.linked_record_projects.read().get(&linked_id).copied();
            if owner != Some(req.project_id) {
                return Err(EngineError::LinkedRecordOfAnotherProject(kind));
            }
        }

        let inputs = validate_runbook_inputs(req.inputs_body.as_ref(), req.raw_body_len)
            .map_err(EngineError::InvalidInputs)?;

        let step_executions = runbook
            .steps
            .into_iter()
            .map(|step| RunbookStepExecutionState {
                step,
                status: RunbookStepExecutionStatus::Pending,
                runner_job_id: None,
                output: None,
                structured_output: None,
                error_message: None,
                exit_code: None,
                note: None,
                started_at: None,
                completed_at: None,
                approved_at: None,
                approved_by_user_id: None,
                completed_by_user_id: None,
            })
            .collect();

        let trigger_type = req.trigger_type;
        let execution = RunbookExecution {
            id: Uuid::new_v4(),
            project_id: req.project_id,
            runbook_id: runbook.id,
            runbook_name_snapshot: runbook_name_snapshot(Some(&runbook.name)),
            status: RunbookExecutionStatus::Scheduled,
            version: 1,
            step_executions,
            inputs,
            trigger_type: Some(trigger_type.clone()),
            trigger_details: req.trigger_details.filter(|details| !details.is_empty()),
            incident_id: req.incident_id,
            alert_id: req.alert_id,
            scheduled_maintenance_id: req.scheduled_maintenance_id,
            triggered_by_user_id: req.triggered_by_user_id,
            created_at: now,
            started_at: None,
            completed_at: None,
            next_look_at: None,
            stuck_after: Some(now + ChronoDuration::minutes(RUNBOOK_STUCK_AFTER_MINUTES)),
            status_message: None,
        };

        // When backed by PostgreSQL + PgJobQueue, write the RunbookExecution row and enqueue its
        // Runbook:Execute job in a single transaction through the shared starter (#21717).
        if let Some(store) = self
            .attached_pg_store()
            .filter(|_| self.queue.uses_pg_jobs_table())
        {
            let step_executions_json = execution
                .step_executions
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| EngineError::Storage(err.to_string()))?;
            let new_run = NewRunbookExecution {
                execution_id: Some(execution.id),
                project_id: execution.project_id,
                runbook_id: execution.runbook_id,
                runbook_name: Some(execution.runbook_name_snapshot.as_str()),
                step_executions: step_executions_json,
                trigger_type: trigger_type.as_str(),
                trigger_details: execution.trigger_details.clone().map(Value::Object),
                inputs: Value::Object(execution.inputs.clone()),
                incident_id: execution.incident_id,
                alert_id: execution.alert_id,
                scheduled_maintenance_id: execution.scheduled_maintenance_id,
                triggered_by_user_id: execution.triggered_by_user_id,
                now,
            };
            let records = self.audit_records();
            start_runbook_execution_tx(store.pool(), records.as_deref(), by, &new_run)
                .await
                .map_err(|err| match err {
                    RunbookStartError::Queue(err) => {
                        EngineError::QueueDispatchFailed(err.to_string())
                    }
                    RunbookStartError::Insert(err) | RunbookStartError::Transaction(err) => {
                        EngineError::Storage(err.to_string())
                    }
                })?;
            return Ok(execution);
        }

        // In-memory or custom test queue path: keep the run before enqueueing so a fast worker
        // finds it, and mark it Failed (with audit log) if the custom queue rejects it.
        self.keep_new_run(&execution).await?;
        self.record_start(&execution, by).await;
        if let Err(error) = self.queue_run(execution.id, Duration::ZERO, now).await {
            let mut failed = execution;
            failed.status = RunbookExecutionStatus::Failed;
            failed.completed_at = Some(now);
            failed.status_message = Some(RUNBOOK_RUN_NOT_QUEUED_REASON.to_string());
            match self.save_run(&mut failed, None, now).await {
                Ok(true) => {
                    self.record_failed(&failed, "Scheduled", now, RUNBOOK_RUN_NOT_QUEUED_REASON)
                        .await;
                }
                Ok(false) => {}
                Err(unsaved) => {
                    tracing::error!(
                        execution_id = %failed.id,
                        error = %unsaved,
                        "a runbook's run that could not be queued could not be marked as failed either"
                    );
                }
            }
            return Err(error);
        }

        Ok(execution)
    }

    /// Enqueues a standalone AI-origin `RunnerJob` (remediation, investigation, or dry-run)
    /// enforcing `AiCommandKillSwitch` and per-project hourly AI command ceilings.
    #[cfg(any(test, feature = "testkit"))]
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_ai_job(
        &self,
        project_id: Uuid,
        origin: RunnerJobOrigin,
        step_type: RunbookStepType,
        quota_kind: AiCommandQuotaKind,
        step_id: String,
        script: String,
        payload: Value,
        runner_id: Option<Uuid>,
        kubernetes_ai_agent_id: Option<Uuid>,
        resource_ai_agent_id: Option<Uuid>,
        cluster_identifier: Option<String>,
        resource_identifier: Option<String>,
        timeout_in_ms: u64,
        now: DateTime<Utc>,
    ) -> Result<RunnerJob, EngineError> {
        self.kill_switch.check_allowed(project_id, origin)?;
        self.ai_quotas.try_consume(project_id, quota_kind, now)?;

        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id,
            runbook_execution_id: None,
            runner_id,
            kubernetes_ai_agent_id,
            resource_ai_agent_id,
            cluster_identifier,
            resource_identifier,
            origin,
            step_id,
            step_type,
            status: RunnerJobStatus::Pending,
            script,
            payload,
            // NEVER attach project secret variable references to AI-origin jobs.
            inputs: Value::Object(Map::new()),
            trigger: None,
            timeout_in_ms: timeout_in_ms.clamp(1_000, MAX_CLAIM_TIMEOUT_MS),
            created_at: now,
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        self.jobs.write().insert(job.job_id, job.clone());
        self.notify_pending_job(&job);
        Ok(job)
    }

    /// Resolves the target Runner UUID (`None` for Global Runner) or returns a refusal
    /// message when the chosen Runner is invalid or disallowed for `step_type` (`A4-T6-09`).
    pub(super) async fn resolve_effective_runner_for_step(
        &self,
        project_id: Uuid,
        execution_id: Uuid,
        step: &RunbookStep,
        step_type: RunbookStepType,
    ) -> Result<Option<Uuid>, String> {
        let choice = ["agentId", "runnerId"]
            .iter()
            .find_map(|field| step.payload.get(field));
        let named = choice.and_then(Value::as_str).unwrap_or_default().trim();
        let picked_global_choice = step.runner_id.is_none() && named.eq_ignore_ascii_case("global");
        let is_unreadable = step.runner_id.is_none()
            && !named.is_empty()
            && !picked_global_choice
            && Uuid::parse_str(named).is_err();
        if is_unreadable {
            return Err(RunnerChoiceRefusal::InvalidRunnerId(named).describe(step_type));
        }
        if let Some(store) = self.attached_pg_store() {
            match store
                .resolve_step_runner_choice(
                    project_id,
                    step_type,
                    step.runner_id,
                    picked_global_choice,
                )
                .await
            {
                Ok(StepRunnerResolution::Custom(rid)) => Ok(Some(rid)),
                Ok(StepRunnerResolution::Global) => Ok(None),
                Ok(StepRunnerResolution::Refused(msg)) => Err(msg),
                Err(err) => {
                    tracing::error!(
                        execution_id = %execution_id,
                        error = %err,
                        "failed to resolve runner choice in PostgreSQL"
                    );
                    Err(format!("Failed to resolve Runner for step: {err}"))
                }
            }
        } else if picked_global_choice && !step_type.is_global_runner_allowed() {
            Err(RunnerChoiceRefusal::NeedsOwnRunner { picks_global: true }.describe(step_type))
        } else {
            Ok(step.runner_id)
        }
    }

    /// Does what `by` asked for at a step: completes or skips the step the run waits on, which
    /// has the run go on, or skips a later one ahead of its turn. When two people act on a run at
    /// the same moment, one of them does and the other is told that the run changed.
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_or_skip_manual_step(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
        step_id: &str,
        action: ManualStepAction,
        expected_version: Option<u64>,
        by: &InteractionProps,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let before = self.read_run(execution_id).await?;
        if before.project_id != project_id {
            return Err(EngineError::ProjectMismatch);
        }
        if expected_version.is_some_and(|version| version != before.version) {
            return Err(EngineError::Conflict(RUN_CHANGED_MESSAGE.to_string()));
        }
        let step_idx = before
            .step_executions
            .iter()
            .position(|state| state.step.id == step_id)
            .ok_or(EngineError::StepNotFound)?;
        let has_run_go_on =
            decide_step_action(action, before.status, &before.step_executions, step_idx)
                .map_err(EngineError::Conflict)?;

        let mut after = before.clone();
        let state = &mut after.step_executions[step_idx];
        if action == ManualStepAction::Complete
            && get_runbook_step_wait(state) == Some(RunbookStepWait::ApprovalToRun)
        {
            state.status = RunbookStepExecutionStatus::Pending;
            state.approved_at = Some(now);
            state.approved_by_user_id = person_of(by);
        } else {
            state.status = match action {
                ManualStepAction::Complete => RunbookStepExecutionStatus::Completed,
                ManualStepAction::Skip => RunbookStepExecutionStatus::Skipped,
            };
            state.completed_at = Some(now);
            state.completed_by_user_id = person_of(by);
        }
        if let Some(note) = note.as_ref().filter(|note| !note.is_empty()) {
            state.note = Some(note.clone());
        }
        if has_run_go_on {
            // Scheduled until a worker takes it up, so that a run whose job is lost is queued again.
            after.status = RunbookExecutionStatus::Scheduled;
        }
        if !self.save_run(&mut after, Some(before.version), now).await? {
            return Err(EngineError::Conflict(RUN_CHANGED_MESSAGE.to_string()));
        }
        let queued = if has_run_go_on {
            self.queue_run(execution_id, Duration::ZERO, now).await
        } else {
            Ok(())
        };
        // A run that waits for its person again is as it was.
        let is_undone = queued.is_err()
            && self
                .put_pause_back(before.clone(), after.version, now)
                .await;
        if !is_undone {
            self.record_step(&before, &after, by).await;
        }
        queued.map(|()| after)
    }

    /// Has a run that could not be queued wait for its person again, so that they can simply act
    /// again, unless a worker took it up after all. Answers whether it waits again.
    async fn put_pause_back(
        &self,
        mut paused: RunbookExecution,
        version: u64,
        now: DateTime<Utc>,
    ) -> bool {
        match self.save_run(&mut paused, Some(version), now).await {
            Ok(is_paused) => is_paused,
            Err(error) => {
                tracing::error!(
                    execution_id = %paused.id,
                    %error,
                    "a runbook's run could not be queued to go on, and could not be paused again either"
                );
                false
            }
        }
    }
}
