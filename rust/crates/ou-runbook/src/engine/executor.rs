use super::*;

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

    async fn build_http_step_context(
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

    /// Returns all `RunnerJob`s currently cached in the engine for `execution_id`.
    pub fn jobs_for_execution(&self, execution_id: Uuid) -> Vec<RunnerJob> {
        self.jobs
            .read()
            .values()
            .filter(|job| job.runbook_execution_id == Some(execution_id))
            .cloned()
            .collect()
    }

    /// Returns the agent ID currently recorded as holding `job_id`, if any.
    pub fn job_claimer(&self, job_id: Uuid) -> Option<Uuid> {
        self.job_claimers.read().get(&job_id).copied()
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
                    && e.trigger_type == RunbookTriggerType::Webhook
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
            trigger_type: req.trigger_type,
            trigger_details: req.trigger_details,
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

        let pg_store = self.attached_pg_store();
        // Write the `RunbookExecution` row to PostgreSQL BEFORE enqueueing the
        // 1-attempt `Runbook:Execute` job so a fast worker on another replica
        // never claims the job before the row exists (#14460 Finding 7).
        if let Some(ref store) = pg_store {
            store
                .upsert_execution(&execution)
                .await
                .map_err(|err| EngineError::Storage(err.to_string()))?;
        }

        self.executions
            .write()
            .insert(execution.id, execution.clone());

        let enqueue_res = self
            .queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: execution.id,
                delay: Duration::ZERO,
                idempotency_key: Some(format!("runbook-start-{}", execution.id)),
                enqueued_at: now,
            })
            .await;

        if let Err(err) = enqueue_res {
            self.executions.write().remove(&execution.id);
            if let Some(ref store) = pg_store {
                let mut failed = execution.clone();
                failed.status = RunbookExecutionStatus::Failed;
                failed.completed_at = Some(now);
                failed.status_message = Some(
                    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again."
                        .to_string(),
                );
                failed.version += 1;
                if let Err(pg_err) = store.upsert_execution(&failed).await {
                    tracing::error!(
                        execution_id = %execution.id,
                        error = %pg_err,
                        "failed to mark RunbookExecution Failed after queue dispatch error"
                    );
                }
            }
            return Err(EngineError::QueueDispatchFailed(err));
        }

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id: execution.project_id,
            resource_id: execution.id,
            actor_user_id: execution.triggered_by_user_id,
            action: "runbook.start".to_string(),
            details: json!({
                "runbookId": execution.runbook_id,
                "triggerType": execution.trigger_type.as_str(),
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
            external_mcp_server_id: None,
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

    /// Non-blocking runbook execution tick (#12161).
    ///
    /// Executes worker-side steps directly and parks runner-side / resource-agent steps
    /// in `WaitingOnRunner` with `next_look_at` + `stuck_after` + delayed check-back job
    /// instead of holding a worker slot.
    ///
    /// The loop is Node's `RunRunbook.runExecution`: settled steps are walked
    /// past, each other step runs (or its job is looked at), and the first
    /// step that fails and may not fails the run, which then says which step
    /// failed and why (`markExecutionFailed`).
    pub async fn run_execution(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        // A run already ended, or none, is no pass to count.
        let counted = self
            .executions
            .read()
            .get(&execution_id)
            .is_some_and(|exec| !exec.status.is_terminal());
        let started = Instant::now();
        let mut ended_elsewhere = false;
        let passed = self
            .run_execution_pass(execution_id, now, &mut ended_elsewhere)
            .await;
        if let (true, Ok(exec)) = (counted, &passed) {
            count_execution_pass(exec, ended_elsewhere, started);
        }
        passed
    }

    /// One pass of [`Self::run_execution`]; `ended_elsewhere` is set when it stops because
    /// another process ended the run (`hasReachedTerminalState`).
    pub(super) async fn run_execution_pass(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
        ended_elsewhere: &mut bool,
    ) -> Result<RunbookExecution, EngineError> {
        let mut exec = self
            .executions
            .read()
            .get(&execution_id)
            .cloned()
            .ok_or(EngineError::ExecutionNotFound)?;

        if exec.status.is_terminal() {
            return Ok(exec);
        }

        if exec.started_at.is_none() {
            exec.started_at = Some(now);
        }
        let prior_stuck_after = exec.stuck_after;
        exec.status = RunbookExecutionStatus::Running;
        // Preserve an existing active step's `stuck_after` deadline instead of clobbering it
        // with `now + 10m` on every check-back tick (`A4-T6-10`).
        exec.stuck_after = prior_stuck_after.or_else(|| compute_execution_stuck_after(&exec, now));

        for idx in 0..exec.step_executions.len() {
            let step = exec.step_executions[idx].step.clone();
            // A settled step is walked past; a failed one, like one that
            // fails now, is weighed below.
            if !exec.step_executions[idx].status.is_settled() {
                // Check before starting the step whether another process (e.g. an API
                // replica handling Cancel) already ended this execution in PostgreSQL.
                if let Some(ended) = self.ended_execution_live(execution_id).await {
                    *ended_elsewhere = true;
                    return Ok(ended);
                }

                // Already waiting for operator approval (or manual action), or requires
                // approval before running and has not been approved yet.
                if exec.step_executions[idx].status
                    == RunbookStepExecutionStatus::WaitingForManualStep
                    || is_approval_needed_before_running(&exec.step_executions[idx])
                {
                    exec.step_executions[idx].status =
                        RunbookStepExecutionStatus::WaitingForManualStep;
                    if exec.step_executions[idx].started_at.is_none() {
                        exec.step_executions[idx].started_at = Some(now);
                    }
                    count_step(step.step_type, "waiting", Instant::now());
                    exec.status = RunbookExecutionStatus::WaitingForManualStep;
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.version += 1;
                    self.executions.write().insert(exec.id, exec.clone());
                    return Ok(exec);
                }

                // Each step is timed from when this pass takes it up, as Node timed it.
                let step_started = Instant::now();
                let result = match step.step_type {
                    RunbookStepType::Manual => {
                        exec.step_executions[idx].status =
                            RunbookStepExecutionStatus::WaitingForManualStep;
                        if exec.step_executions[idx].started_at.is_none() {
                            exec.step_executions[idx].started_at = Some(now);
                        }
                        count_step(step.step_type, "waiting", step_started);
                        exec.status = RunbookExecutionStatus::WaitingForManualStep;
                        exec.next_look_at = None;
                        exec.stuck_after = None;
                        exec.version += 1;
                        self.executions.write().insert(exec.id, exec.clone());
                        return Ok(exec);
                    }
                    RunbookStepType::HttpRequest | RunbookStepType::Ai => {
                        exec.step_executions[idx].status = RunbookStepExecutionStatus::Running;
                        exec.step_executions[idx].started_at = Some(now);
                        exec.stuck_after = compute_execution_stuck_after(&exec, now);
                        let result = if step.step_type == RunbookStepType::HttpRequest {
                            let http_ctx = self.build_http_step_context(&exec, &step).await;
                            self.worker_executor
                                .execute_http_step_with_context(&http_ctx, &step)
                                .await
                        } else {
                            let ai_ctx = AiStepExecutionContext {
                                project_id: exec.project_id,
                                runbook_id: exec.runbook_id,
                                execution_id: exec.id,
                                runbook_name: &exec.runbook_name_snapshot,
                                incident_id: exec.incident_id,
                                alert_id: exec.alert_id,
                                scheduled_maintenance_id: exec.scheduled_maintenance_id,
                                triggered_by_user_id: exec.triggered_by_user_id,
                                previous_steps: &exec.step_executions[..idx],
                            };
                            self.worker_executor
                                .execute_ai_step_with_trigger(
                                    &ai_ctx,
                                    exec.trigger_type,
                                    exec.trigger_details.as_deref(),
                                    &step,
                                    &exec.inputs,
                                )
                                .await
                        };
                        // A run cancelled while its step ran keeps its end:
                        // the result is not recorded and nothing more runs
                        // (runExecution's hasReachedTerminalState).
                        if let Some(ended) = self.ended_execution_live(execution_id).await {
                            *ended_elsewhere = true;
                            return Ok(ended);
                        }
                        result
                    }
                    // A script step with nothing to run is done at once,
                    // sending nothing (dispatchToAgent's isNoOp).
                    RunbookStepType::JavaScript | RunbookStepType::Bash
                        if step.script.is_empty() =>
                    {
                        RunnerJobResult {
                            success: true,
                            output: String::new(),
                            structured_output: None,
                            exit_code: None,
                            error_message: None,
                        }
                    }
                    RunbookStepType::JavaScript
                    | RunbookStepType::Bash
                    | RunbookStepType::Ssh
                    | RunbookStepType::Kubernetes
                    | RunbookStepType::Kubectl
                    | RunbookStepType::McpProxy
                    | RunbookStepType::ResourceCommand => {
                        let claim_timeout_ms = clamp_claim_timeout_ms(step.claim_timeout_ms);
                        match self.look_at_step_job(
                            exec.id,
                            &step.id,
                            exec.step_executions[idx].runner_job_id,
                            exec.next_look_at,
                            claim_timeout_ms,
                            now,
                        ) {
                            StepJobLook::Finished(result) => result,
                            StepJobLook::Unclaimed => {
                                // Still within claim window: remain parked without blocking,
                                // preserving the step's original `stuck_after` deadline (`A4-T6-10`).
                                count_step(step.step_type, "waiting", step_started);
                                exec.status = RunbookExecutionStatus::WaitingOnRunner;
                                exec.stuck_after = prior_stuck_after
                                    .or_else(|| compute_execution_stuck_after(&exec, now));
                                exec.version += 1;
                                self.executions.write().insert(exec.id, exec.clone());
                                return Ok(exec);
                            }
                            StepJobLook::Held => {
                                // Claimed or Running: re-schedule check-back and stay parked,
                                // preserving the step's original `stuck_after` deadline (`A4-T6-10`).
                                count_step(step.step_type, "waiting", step_started);
                                exec.status = RunbookExecutionStatus::WaitingOnRunner;
                                exec.stuck_after = prior_stuck_after
                                    .or_else(|| compute_execution_stuck_after(&exec, now));
                                exec.next_look_at =
                                    Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
                                exec.version += 1;
                                self.executions.write().insert(exec.id, exec.clone());
                                let _ = self
                                    .queue
                                    .enqueue(QueuedRunbookJob {
                                        runbook_execution_id: exec.id,
                                        delay: Duration::from_millis(JOB_LEASE_MS),
                                        idempotency_key: Some(format!(
                                            "runbook-check-{}-{}",
                                            exec.id, exec.version
                                        )),
                                        enqueued_at: now,
                                    })
                                    .await;
                                return Ok(exec);
                            }
                            StepJobLook::Send => {
                                if let Some(ended) = self.ended_execution_live(execution_id).await {
                                    *ended_elsewhere = true;
                                    return Ok(ended);
                                }
                                let effective_runner_id = match self
                                    .resolve_effective_runner_for_step(
                                        exec.project_id,
                                        exec.id,
                                        &step,
                                    )
                                    .await
                                {
                                    Ok(rid) => rid,
                                    Err(msg) => {
                                        record_step_result(
                                            &mut exec.step_executions[idx],
                                            failed_step_result(msg),
                                            now,
                                            step_started,
                                        );
                                        if !step.continue_on_error {
                                            break;
                                        }
                                        continue;
                                    }
                                };
                                let parked = self
                                    .send_step_job(
                                        exec,
                                        idx,
                                        effective_runner_id,
                                        claim_timeout_ms,
                                        now,
                                    )
                                    .await;
                                count_step(step.step_type, "waiting", step_started);
                                return Ok(parked);
                            }
                        }
                    }
                };
                record_step_result(&mut exec.step_executions[idx], result, now, step_started);
                // Legacy pre-migration run whose step snapshot still holds `requireApproval`
                // pauses after the step runs until an operator approves continuing.
                if exec.step_executions[idx].status == RunbookStepExecutionStatus::Completed
                    && has_approval_after_step(&step)
                    && !step_requires_approval_before_running(&step)
                    && exec.step_executions[idx].approved_at.is_none()
                {
                    exec.step_executions[idx].status =
                        RunbookStepExecutionStatus::WaitingForManualStep;
                    exec.status = RunbookExecutionStatus::WaitingForManualStep;
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.version += 1;
                    self.executions.write().insert(exec.id, exec.clone());
                    return Ok(exec);
                }
            }
            if exec.step_executions[idx].status == RunbookStepExecutionStatus::Failed
                && !step.continue_on_error
            {
                break;
            }
        }

        // Re-check terminal state before finalizing across replicas so a concurrent
        // Cancel is never overwritten with Completed or Failed.
        if let Some(ended) = self.ended_execution_live(execution_id).await {
            *ended_elsewhere = true;
            return Ok(ended);
        }

        // Node's markExecutionFailed, or markExecutionCompleted when every
        // step is settled.
        if let Some(reason) = failure_reason(&exec) {
            exec.status = RunbookExecutionStatus::Failed;
            exec.status_message = Some(reason);
        } else {
            exec.status = RunbookExecutionStatus::Completed;
        }
        exec.completed_at = Some(now);
        exec.next_look_at = None;
        exec.stuck_after = None;
        exec.version += 1;
        self.executions.write().insert(exec.id, exec.clone());
        Ok(exec)
    }

    /// Resolves the target Runner UUID (`None` for Global Runner) or returns a refusal
    /// message when the chosen Runner is invalid or disallowed for `step.step_type` (`A4-T6-09`).
    async fn resolve_effective_runner_for_step(
        &self,
        project_id: Uuid,
        execution_id: Uuid,
        step: &RunbookStep,
    ) -> Result<Option<Uuid>, String> {
        let uses_runner = step.step_type != RunbookStepType::ResourceCommand
            && !(step.step_type == RunbookStepType::Kubectl && step.cluster_identifier.is_some());
        if !uses_runner {
            return Ok(step.runner_id);
        }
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
                    step.step_type,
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
        } else if picked_global_choice && !step.step_type.is_global_runner_allowed() {
            Err(
                "This step picked a global Runner, but global Runners run JavaScript steps only. Open the step and pick one of your Runners."
                    .to_owned(),
            )
        } else {
            Ok(step.runner_id)
        }
    }

    /// The run as stored, if it has ended in memory.
    pub(super) fn ended_execution(&self, execution_id: Uuid) -> Option<RunbookExecution> {
        self.executions
            .read()
            .get(&execution_id)
            .filter(|exec| exec.status.is_terminal())
            .cloned()
    }

    /// Checks both local memory and PostgreSQL (when attached) for a terminal status
    /// so a Cancel issued on another replica stops this worker immediately (#14460 Finding 7).
    pub(super) async fn ended_execution_live(
        &self,
        execution_id: Uuid,
    ) -> Option<RunbookExecution> {
        if let Some(ended) = self.ended_execution(execution_id) {
            return Some(ended);
        }
        let store = self.attached_pg_store()?;
        match store.get_execution_status(execution_id).await {
            Ok(Some(status)) if status.is_terminal() => {
                match store.get_execution(execution_id).await {
                    Ok(Some(pg_exec)) => {
                        self.executions.write().insert(pg_exec.id, pg_exec.clone());
                        Some(pg_exec)
                    }
                    Ok(None) => None,
                    Err(err) => {
                        tracing::error!(
                            execution_id = %execution_id,
                            error = %err,
                            "failed to reload terminal RunbookExecution from PostgreSQL"
                        );
                        let mut fallback = self.executions.read().get(&execution_id).cloned()?;
                        fallback.status = status;
                        self.executions
                            .write()
                            .insert(fallback.id, fallback.clone());
                        Some(fallback)
                    }
                }
            }
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(
                    execution_id = %execution_id,
                    error = %err,
                    "failed to check RunbookExecution status in PostgreSQL"
                );
                None
            }
        }
    }

    /// What the job a runner-side step sent says now (#12161), as Node's
    /// dispatchToAgent reads the job a step already has. No job - none sent
    /// yet, or its record gone, where Node finds no latest job for the step
    /// - means one is to be sent.
    pub(super) fn look_at_step_job(
        &self,
        execution_id: Uuid,
        step_id: &str,
        job_id: Option<Uuid>,
        claim_deadline: Option<DateTime<Utc>>,
        claim_timeout_ms: u64,
        now: DateTime<Utc>,
    ) -> StepJobLook {
        let mut jobs = self.jobs.write();
        let resolved_id = job_id.or_else(|| {
            jobs.values()
                .filter(|j| j.runbook_execution_id == Some(execution_id) && j.step_id == step_id)
                .max_by_key(|j| (j.created_at, j.job_id))
                .map(|j| j.job_id)
        });
        let Some(job) = resolved_id.and_then(|id| jobs.get_mut(&id)) else {
            return StepJobLook::Send;
        };
        if job.status.is_terminal() {
            return StepJobLook::Finished(step_result_of_job(job));
        }
        if job.status != RunnerJobStatus::Pending {
            // Check lease expiration and overall execution timeout on Claimed/Running jobs
            // (`RunnerJobService.ts:3805-3842`, `A4-T6-10`).
            let overall_deadline = match job.claimed_at {
                Some(claimed_at) => {
                    claimed_at + ChronoDuration::milliseconds(job.timeout_in_ms as i64)
                }
                None => {
                    job.created_at
                        + ChronoDuration::milliseconds(
                            claim_timeout_ms.saturating_add(job.timeout_in_ms) as i64,
                        )
                }
            };
            let timeout_kind = if job.lease_expires_at.is_some_and(|exp| now > exp) {
                Some(StepJobTimeoutKind::LeaseExpired)
            } else if now > overall_deadline {
                Some(StepJobTimeoutKind::Overall)
            } else {
                None
            };
            if let Some(kind) = timeout_kind {
                let msg = describe_step_job_timeout(job, kind, claim_timeout_ms);
                job.status = RunnerJobStatus::TimedOut;
                job.result = Some(failed_step_result(msg.clone()));
                return StepJobLook::Finished(failed_step_result(msg));
            }
            return StepJobLook::Held;
        }
        if !claim_deadline.is_some_and(|deadline| now >= deadline) {
            return StepJobLook::Unclaimed;
        }
        let msg = describe_step_job_timeout(job, StepJobTimeoutKind::Unclaimed, claim_timeout_ms);
        job.status = RunnerJobStatus::TimedOut;
        job.result = Some(failed_step_result(msg.clone()));
        StepJobLook::Finished(failed_step_result(msg))
    }

    /// Parks the run on a new job for its runner-side step (#12161): a
    /// Pending `RunnerJob` and a delayed check-back on the `Runbook` queue.
    pub(super) async fn send_step_job(
        &self,
        mut exec: RunbookExecution,
        idx: usize,
        effective_runner_id: Option<Uuid>,
        claim_timeout_ms: u64,
        now: DateTime<Utc>,
    ) -> RunbookExecution {
        let step = &exec.step_executions[idx].step;
        // A job no Runner of the project's own is named for goes to the
        // global Runners, which run a step for five minutes at most (Node's
        // clampGlobalRunnerExecutionTimeoutInMs).
        let step_timeout_ms = if runs_on_global_runner(effective_runner_id, step.step_type) {
            resolve_step_timeout_ms(step.timeout_in_ms).min(GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS)
        } else {
            resolve_step_timeout_ms(step.timeout_in_ms)
        };
        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id: exec.project_id,
            runbook_execution_id: Some(exec.id),
            runner_id: effective_runner_id,
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: step.resource_ai_agent_id,
            cluster_identifier: step.cluster_identifier.clone(),
            resource_identifier: step.resource_identifier.clone(),
            origin: RunnerJobOrigin::Runbook,
            step_id: step.id.clone(),
            step_type: step.step_type,
            status: RunnerJobStatus::Pending,
            script: step.script.clone(),
            payload: step.payload.clone(),
            secret_variable_names: step.secret_variable_names.clone(),
            external_mcp_server_id: step.external_mcp_server_id,
            inputs: Value::Object(exec.inputs.clone()),
            trigger: Some(exec.trigger_type.as_str().to_string()),
            timeout_in_ms: step_timeout_ms,
            created_at: now,
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        let job_id = job.job_id;
        self.jobs.write().insert(job_id, job);

        let next_look_at = now + ChronoDuration::milliseconds(claim_timeout_ms as i64);
        let stuck_after = now
            + ChronoDuration::milliseconds(
                claim_timeout_ms
                    .saturating_add(step_timeout_ms)
                    .saturating_add(STUCK_EXECUTION_GRACE_MS) as i64,
            );

        exec.step_executions[idx].status = RunbookStepExecutionStatus::WaitingOnRunner;
        exec.step_executions[idx].runner_job_id = Some(job_id);
        exec.step_executions[idx].started_at = Some(now);
        exec.status = RunbookExecutionStatus::WaitingOnRunner;
        exec.next_look_at = Some(next_look_at);
        exec.stuck_after = Some(stuck_after);
        exec.version += 1;
        self.executions.write().insert(exec.id, exec.clone());

        let _ = self
            .queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: exec.id,
                delay: Duration::from_millis(claim_timeout_ms),
                idempotency_key: Some(format!("runbook-park-{job_id}")),
                enqueued_at: now,
            })
            .await;
        exec
    }

    /// Optimistic CAS transition for operator Complete / Skip on a `WaitingForManualStep`
    /// execution. Rolls back state & version cleanly if queue dispatch fails.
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
        let previous = {
            let mut guard = self.executions.write();
            let exec = guard
                .get_mut(&execution_id)
                .ok_or(EngineError::ExecutionNotFound)?;

            if exec.project_id != project_id {
                return Err(EngineError::ProjectMismatch);
            }
            if exec.status != RunbookExecutionStatus::WaitingForManualStep {
                return Err(EngineError::Conflict(format!(
                    "execution is {:?}, expected WaitingForManualStep",
                    exec.status
                )));
            }
            if let Some(ver) = expected_version {
                if exec.version != ver {
                    return Err(EngineError::Conflict(format!(
                        "optimistic CAS version mismatch: expected {ver}, actual {}",
                        exec.version
                    )));
                }
            }

            let step_idx = exec
                .step_executions
                .iter()
                .position(|s| s.step.id == step_id)
                .ok_or(EngineError::StepNotFound)?;

            let awaiting_idx = exec
                .step_executions
                .iter()
                .position(|s| s.status == RunbookStepExecutionStatus::WaitingForManualStep);

            let resumes_execution = if awaiting_idx == Some(step_idx) {
                true
            } else if action == ManualStepAction::Skip
                && awaiting_idx.is_some_and(|await_i| step_idx > await_i)
                && exec.step_executions[step_idx].status == RunbookStepExecutionStatus::Pending
                && !is_step_a_stop_for_a_person(&exec.step_executions[step_idx].step)
            {
                false
            } else {
                return Err(EngineError::Conflict(format!(
                    "step `{step_id}` is {:?}, not WaitingForManualStep",
                    exec.step_executions[step_idx].status
                )));
            };

            let snapshot = exec.clone();
            let step_state = &mut exec.step_executions[step_idx];
            if action == ManualStepAction::Complete
                && get_runbook_step_wait(step_state) == Some(RunbookStepWait::ApprovalToRun)
            {
                step_state.status = RunbookStepExecutionStatus::Pending;
                step_state.approved_at = Some(now);
                step_state.approved_by_user_id = actor_user_id;
            } else {
                step_state.status = match action {
                    ManualStepAction::Complete => RunbookStepExecutionStatus::Completed,
                    ManualStepAction::Skip => RunbookStepExecutionStatus::Skipped,
                };
                step_state.completed_at = Some(now);
                step_state.completed_by_user_id = actor_user_id;
            }
            step_state.note = note.clone();
            if resumes_execution {
                // Handed back to the queue: Scheduled until a worker picks it up
                // (Node's advanceStep), so a lost resume job is requeued.
                exec.status = RunbookExecutionStatus::Scheduled;
            }
            exec.version += 1;
            (snapshot, exec.clone(), resumes_execution)
        };

        let (before, after, resumes_execution) = previous;

        // Persist the updated step state to PostgreSQL BEFORE enqueueing the
        // resume job so a fast worker never reads stale WaitingForManualStep state.
        let pg_store = self.attached_pg_store();
        if let Some(ref store) = pg_store {
            match store.upsert_execution_if_active(&after).await {
                Ok(true) => {}
                Ok(false) => {
                    self.executions.write().insert(execution_id, before);
                    return Err(EngineError::Conflict(
                        "execution is already terminal".to_string(),
                    ));
                }
                Err(err) => {
                    self.executions.write().insert(execution_id, before);
                    return Err(EngineError::Storage(err.to_string()));
                }
            }
        }

        // Enqueue resume job only when advancing the step the run was paused on;
        // rollback execution CAS state atomically on dispatch failure!
        if resumes_execution {
            if let Err(err) = self
                .queue
                .enqueue(QueuedRunbookJob {
                    runbook_execution_id: execution_id,
                    delay: Duration::ZERO,
                    idempotency_key: Some(format!(
                        "manual-resume-{execution_id}-{}",
                        after.version
                    )),
                    enqueued_at: now,
                })
                .await
            {
                self.executions.write().insert(execution_id, before.clone());
                if let Some(ref store) = pg_store {
                    if let Err(pg_err) = store.upsert_execution_if_active(&before).await {
                        tracing::error!(
                            execution_id = %execution_id,
                            error = %pg_err,
                            "failed to roll back RunbookExecution in PostgreSQL after resume enqueue failure"
                        );
                    }
                }
                return Err(EngineError::QueueDispatchFailed(err));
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
}
