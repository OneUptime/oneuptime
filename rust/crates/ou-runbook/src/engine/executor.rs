use super::*;

/// Why a run that could not be queued failed.
const RUN_NOT_QUEUED_MESSAGE: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";

/// What a person is told whose action came too late: the run went on, or somebody else acted.
pub(super) const RUN_CHANGED_MESSAGE: &str = "This execution changed while your request was being handled, so nothing was updated. Someone may have just acted on it: refresh and try again.";

impl RunbookExecutionEngine {
    /// Creates a new engine with custom queue and worker step executor.
    pub fn new(
        queue: Arc<dyn RunbookQueueDispatcher>,
        worker_executor: Arc<dyn WorkerStepExecutor>,
    ) -> Self {
        Self {
            runbooks: RwLock::new(HashMap::new()),
            executions: RwLock::new(HashMap::new()),
            jobs: RwLock::new(HashMap::new()),
            linked_record_projects: RwLock::new(HashMap::new()),
            project_secrets: RwLock::new(HashMap::new()),
            runbook_variables: RwLock::new(HashMap::new()),
            audit_logs: RwLock::new(Vec::new()),
            runner_heartbeats: RwLock::new(HashMap::new()),
            job_claimers: RwLock::new(HashMap::new()),
            pg_store: RwLock::new(None),
            kill_switch: Arc::new(AiCommandKillSwitch::new()),
            ai_quotas: Arc::new(HourlyAiQuotaTracker::new()),
            queue,
            worker_executor,
        }
    }

    /// Creates a new engine backed by `InMemoryRunbookQueue` and `DefaultWorkerStepExecutor`.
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

    /// Stores a project secret variable (resolved ONLY ephemerally at claim time for `Runbook` origin on non-k8s runners).
    pub fn set_project_secret(
        &self,
        project_id: Uuid,
        name: impl Into<String>,
        value: impl Into<String>,
    ) {
        self.project_secrets
            .write()
            .insert((project_id, name.into()), value.into());
    }

    /// Registers or updates a `RunbookVariable` record (global or runbook-scoped, plain or secret,
    /// with per-Runner ACLs) in the in-memory store.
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

    /// Records a runner heartbeat timestamp for `Runner:UpdateLiveStatus`.
    pub fn record_runner_heartbeat(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
        status: RunnerConnectionStatus,
    ) {
        self.runner_heartbeats
            .write()
            .insert(runner_id, (now, status));
    }

    /// Reads a runner's live connection status.
    pub fn get_runner_status(&self, runner_id: Uuid) -> Option<RunnerConnectionStatus> {
        self.runner_heartbeats
            .read()
            .get(&runner_id)
            .map(|(_, s)| *s)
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
        self.jobs.write().insert(job_id, job);
        if let Some(agent_id) = assigned_agent_id {
            self.job_claimers.write().insert(job_id, agent_id);
        }
    }

    /// Lists all recorded audit entries.
    pub fn audit_logs(&self) -> Vec<RunbookAuditEntry> {
        self.audit_logs.read().clone()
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

    /// Updates a runbook's webhook secret key and emits an audit log entry.
    pub fn set_webhook_secret(
        &self,
        runbook_id: Uuid,
        project_id: Uuid,
        new_secret: String,
        actor_user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<String, EngineError> {
        let mut guard = self.runbooks.write();
        let rb = guard
            .get_mut(&runbook_id)
            .ok_or(EngineError::RunbookNotFound)?;
        if rb.project_id != project_id {
            return Err(EngineError::ProjectMismatch);
        }
        rb.webhook_secret_key = Some(new_secret.clone());
        drop(guard);

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id,
            resource_id: runbook_id,
            actor_user_id,
            action: "runbook.webhook_secret.reset".to_string(),
            details: json!({ "rotated": true }),
        });
        Ok(new_secret)
    }

    /// Validates project ownership, inputs, and runbook state, then creates a `Scheduled`
    /// execution and dispatches it onto the `Runbook` queue.
    pub async fn start_execution(
        &self,
        req: StartRunbookRequest,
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
        for linked_id in [req.incident_id, req.alert_id, req.scheduled_maintenance_id]
            .into_iter()
            .flatten()
        {
            let owner = self.linked_record_projects.read().get(&linked_id).copied();
            if owner != Some(req.project_id) {
                return Err(EngineError::ProjectMismatch);
            }
        }

        let inputs = validate_runbook_inputs(req.inputs_body.as_ref(), req.raw_body_len)
            .map_err(EngineError::InvalidInputs)?;

        let mut normalized_steps = move_approvals_before_their_steps(&runbook.steps);
        if normalized_steps.iter().any(|s| s.order.is_some()) {
            let mut indexed: Vec<(usize, RunbookStep)> =
                normalized_steps.into_iter().enumerate().collect();
            indexed.sort_by(|(ia, a), (ib, b)| {
                a.order
                    .unwrap_or(0)
                    .cmp(&b.order.unwrap_or(0))
                    .then_with(|| ia.cmp(ib))
            });
            normalized_steps = indexed.into_iter().map(|(_, s)| s).collect();
        }

        let step_executions = normalized_steps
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

        let execution = RunbookExecution {
            id: Uuid::new_v4(),
            project_id: req.project_id,
            runbook_id: runbook.id,
            runbook_name_snapshot: runbook.name,
            status: RunbookExecutionStatus::Scheduled,
            version: 1,
            step_executions,
            inputs,
            trigger_type: Some(req.trigger_type),
            trigger_details: req.trigger_details.filter(|details| !details.is_empty()),
            incident_id: req.incident_id,
            alert_id: req.alert_id,
            scheduled_maintenance_id: req.scheduled_maintenance_id,
            triggered_by_user_id: req.triggered_by_user_id,
            created_at: now,
            started_at: None,
            completed_at: None,
            next_look_at: None,
            stuck_after: None,
            status_message: None,
        };

        // The run is kept before it is queued: a fast worker finds it.
        self.keep_new_run(&execution).await?;
        if let Err(error) = self.queue_run(execution.id, Duration::ZERO, now).await {
            let mut failed = execution;
            failed.status = RunbookExecutionStatus::Failed;
            failed.completed_at = Some(now);
            failed.status_message = Some(RUN_NOT_QUEUED_MESSAGE.to_string());
            if let Err(unsaved) = self.save_run(&mut failed, None, now).await {
                tracing::error!(
                    execution_id = %failed.id,
                    error = %unsaved,
                    "a runbook's run that could not be queued could not be marked as failed either"
                );
            }
            return Err(error);
        }

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id: execution.project_id,
            resource_id: execution.id,
            actor_user_id: execution.triggered_by_user_id,
            action: "runbook.start".to_string(),
            details: json!({
                "runbookId": execution.runbook_id,
                "triggerType": execution.trigger_type,
            }),
        });

        Ok(execution)
    }

    /// Enqueues a standalone AI-origin `RunnerJob` (remediation, investigation, or dry-run)
    /// enforcing `AiCommandKillSwitch` and per-project hourly AI command ceilings.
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
            secret_variable_names: Vec::new(),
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
        let picked_global_choice = step.runner_id.is_none()
            && step
                .payload
                .get("agentId")
                .or_else(|| step.payload.get("runnerId"))
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("global"));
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
            Err(
                "This step picked a global Runner, but global Runners run JavaScript steps only. Open the step and pick one of your Runners."
                    .to_owned(),
            )
        } else {
            Ok(step.runner_id)
        }
    }

    /// Does what a person asked for at a step: completes or skips the step the run waits on, which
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
        actor_user_id: Option<Uuid>,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let before = self.read_run(execution_id).await?;
        if before.project_id != project_id {
            return Err(EngineError::ProjectMismatch);
        }
        if before.status != RunbookExecutionStatus::WaitingForManualStep {
            return Err(EngineError::Conflict(format!(
                "execution is {:?}, expected WaitingForManualStep",
                before.status
            )));
        }
        if expected_version.is_some_and(|version| version != before.version) {
            return Err(EngineError::Conflict(RUN_CHANGED_MESSAGE.to_string()));
        }
        let step_idx = before
            .step_executions
            .iter()
            .position(|state| state.step.id == step_id)
            .ok_or(EngineError::StepNotFound)?;
        let awaited_idx = before
            .step_executions
            .iter()
            .position(|state| state.status == RunbookStepExecutionStatus::WaitingForManualStep);
        let has_run_go_on = awaited_idx == Some(step_idx);
        let is_skipped_ahead = action == ManualStepAction::Skip
            && awaited_idx.is_some_and(|awaited| step_idx > awaited)
            && before.step_executions[step_idx].status == RunbookStepExecutionStatus::Pending
            && !is_step_a_stop_for_a_person(&before.step_executions[step_idx].step);
        if !has_run_go_on && !is_skipped_ahead {
            return Err(EngineError::Conflict(format!(
                "step `{step_id}` is {:?}, not WaitingForManualStep",
                before.step_executions[step_idx].status
            )));
        }

        let mut after = before.clone();
        let state = &mut after.step_executions[step_idx];
        if action == ManualStepAction::Complete
            && get_runbook_step_wait(state) == Some(RunbookStepWait::ApprovalToRun)
        {
            state.status = RunbookStepExecutionStatus::Pending;
            state.approved_at = Some(now);
            state.approved_by_user_id = actor_user_id;
        } else {
            state.status = match action {
                ManualStepAction::Complete => RunbookStepExecutionStatus::Completed,
                ManualStepAction::Skip => RunbookStepExecutionStatus::Skipped,
            };
            state.completed_at = Some(now);
            state.completed_by_user_id = actor_user_id;
        }
        state.note = note.clone();
        if has_run_go_on {
            // Scheduled until a worker takes it up, so that a run whose job is lost is queued again.
            after.status = RunbookExecutionStatus::Scheduled;
        }
        if !self.save_run(&mut after, Some(before.version), now).await? {
            return Err(EngineError::Conflict(RUN_CHANGED_MESSAGE.to_string()));
        }
        if has_run_go_on {
            if let Err(error) = self.queue_run(execution_id, Duration::ZERO, now).await {
                self.put_pause_back(before, after.version, now).await;
                return Err(error);
            }
        }

        let audit_action = match action {
            ManualStepAction::Complete => "runbook.step.complete",
            ManualStepAction::Skip => "runbook.step.skip",
        };
        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id,
            resource_id: execution_id,
            actor_user_id,
            action: audit_action.to_string(),
            details: json!({
                "stepId": step_id,
                "note": note,
                "version": after.version,
            }),
        });

        Ok(after)
    }

    /// Has a run that could not be queued wait for its person again, so that they can simply act
    /// again, unless a worker took it up after all.
    async fn put_pause_back(&self, mut paused: RunbookExecution, version: u64, now: DateTime<Utc>) {
        if let Err(error) = self.save_run(&mut paused, Some(version), now).await {
            tracing::error!(
                execution_id = %paused.id,
                %error,
                "a runbook's run could not be queued to go on, and could not be paused again either"
            );
        }
    }
}
