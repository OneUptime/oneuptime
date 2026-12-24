use super::*;

/// How often a cancel looks at a run anew that goes on while it is being cancelled.
const CANCEL_TRIES: usize = 10;

impl RunbookExecutionEngine {
    /// Cancels a run that has not ended, and calls its jobs back from their Runners. The worker that
    /// is at the run finds it cancelled when it writes next, and does nothing more for it.
    pub async fn cancel_execution(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
        actor_user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        for _try in 0..CANCEL_TRIES {
            let mut run = self.read_run(execution_id).await?;
            if run.project_id != project_id {
                return Err(EngineError::ProjectMismatch);
            }
            if run.status.is_terminal() {
                return Err(EngineError::Conflict(format!(
                    "execution is already terminal ({:?})",
                    run.status
                )));
            }
            let read_at = run.version;
            run.status = RunbookExecutionStatus::Cancelled;
            run.completed_at = Some(now);
            run.next_look_at = None;
            run.status_message = Some("Execution cancelled by operator.".to_string());
            for state in &mut run.step_executions {
                if !state.status.is_settled() {
                    state.status = RunbookStepExecutionStatus::Cancelled;
                    state.completed_at = Some(now);
                }
            }
            // A run that went on since it was read is read again: what its steps brought is kept.
            if !self.save_run(&mut run, Some(read_at), now).await? {
                continue;
            }
            self.call_back_jobs(execution_id, now).await?;
            self.record_audit(RunbookAuditEntry {
                timestamp: now,
                project_id,
                resource_id: execution_id,
                actor_user_id,
                action: "runbook.cancel".to_string(),
                details: json!({}),
            });
            return Ok(run);
        }
        Err(EngineError::Conflict(RUN_CHANGED_MESSAGE.to_string()))
    }

    /// Cancels all non-terminal `RunnerJob`s associated with `execution_id`.
    pub fn cancel_jobs_for_execution(&self, execution_id: Uuid) -> usize {
        let mut count = 0;
        let mut guard = self.jobs.write();
        for job in guard.values_mut() {
            if job.runbook_execution_id == Some(execution_id) && !job.status.is_terminal() {
                job.status = RunnerJobStatus::Cancelled;
                job.result = Some(RunnerJobResult {
                    success: false,
                    output: String::new(),
                    structured_output: None,
                    exit_code: None,
                    error_message: Some("Runbook execution was cancelled.".to_string()),
                });
                count += 1;
            }
        }
        count
    }

    /// Atomically claims the next eligible `Pending` `RunnerJob` (`FOR UPDATE SKIP LOCKED`
    /// semantics) for a Runner, setting a 30s lease (`JOB_LEASE_MS`), checking
    /// `AiCommandKillSwitch`, and resolving ephemeral runbook secrets ONLY at claim time.
    #[allow(clippy::too_many_arguments)]
    pub fn claim_next_runner_job(
        &self,
        runner_id: Uuid,
        is_global_runner: bool,
        is_kubernetes_agent: bool,
        allowed_origins: &[RunnerJobOrigin],
        allowed_step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<(RunnerJob, ResolvedJobSecrets)> {
        let mut guard = self.jobs.write();

        // Pick oldest Pending job matching targeting, origin, step type, and cluster.
        let mut candidates: Vec<&mut RunnerJob> = guard
            .values_mut()
            .filter(|j| {
                if j.status != RunnerJobStatus::Pending {
                    return false;
                }
                if !allowed_origins.contains(&j.origin)
                    || !allowed_step_types.contains(&j.step_type)
                {
                    return false;
                }
                if is_global_runner {
                    if j.runner_id.is_some() && j.runner_id != Some(runner_id) {
                        return false;
                    }
                    if !j.step_type.is_global_runner_allowed() || j.origin.is_ai_origin() {
                        return false;
                    }
                } else if j.runner_id != Some(runner_id) {
                    return false;
                }
                // Not yet Node's: a kubectl job with no cluster goes to any
                // Runner that asks, and one of another cluster is left for
                // the next; Node fails both at claim (RunnerIngress).
                if j.step_type == RunbookStepType::Kubectl {
                    if let Some(job_cluster) = j.cluster_identifier.as_deref() {
                        if cluster_identifier != Some(job_cluster) {
                            return false;
                        }
                    }
                }
                true
            })
            .collect();

        candidates.sort_by_key(|j| (j.created_at, j.job_id));

        for job in candidates {
            if self.refuse_claim_if_ai_off(job) {
                continue;
            }

            job.status = RunnerJobStatus::Claimed;
            job.claimed_at = Some(now);
            job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
            self.job_claimers.write().insert(job.job_id, runner_id);

            let resolved = self.resolve_secrets_for_claim(job, is_kubernetes_agent);
            job.resolved_secret_values = resolved.secret_values.clone();
            return Some((job.clone(), resolved));
        }

        None
    }

    /// Atomically claims the next eligible `Pending` job for a dedicated Kubernetes AI agent
    /// or Resource AI agent. NEVER resolves project secrets.
    pub fn claim_next_dedicated_ai_agent_job(
        &self,
        agent_id: Uuid,
        is_kubernetes_ai_agent: bool,
        expected_identifier: &str,
        now: DateTime<Utc>,
    ) -> Option<RunnerJob> {
        let mut guard = self.jobs.write();
        let mut candidates: Vec<&mut RunnerJob> = guard
            .values_mut()
            .filter(|j| {
                if j.status != RunnerJobStatus::Pending {
                    return false;
                }
                if is_kubernetes_ai_agent {
                    j.kubernetes_ai_agent_id == Some(agent_id)
                        && j.step_type == RunbookStepType::Kubectl
                        && j.cluster_identifier.as_deref() == Some(expected_identifier)
                } else {
                    j.resource_ai_agent_id == Some(agent_id)
                        && j.step_type == RunbookStepType::ResourceCommand
                        && j.resource_identifier.as_deref() == Some(expected_identifier)
                }
            })
            .collect();
        candidates.sort_by_key(|j| (j.created_at, j.job_id));

        for job in candidates {
            if self.refuse_claim_if_ai_off(job) {
                continue;
            }
            job.status = RunnerJobStatus::Claimed;
            job.claimed_at = Some(now);
            job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
            self.job_claimers.write().insert(job.job_id, agent_id);
            // AI agents NEVER receive project secrets.
            job.resolved_secret_values.clear();
            return Some(job.clone());
        }
        None
    }

    /// Whether `agent_id` holds the job: the agent that claimed it, as
    /// Node's `assignedAgentId`. A job no agent has claimed yet is held to
    /// the agent it was meant for - which, for one with no Runner of a
    /// project's own, is any.
    pub(super) fn holds_job(&self, job: &RunnerJob, agent_id: Uuid) -> bool {
        match self.job_claimers.read().get(&job.job_id) {
            Some(claimer) => *claimer == agent_id,
            None => {
                job.runner_id == Some(agent_id)
                    || job.kubernetes_ai_agent_id == Some(agent_id)
                    || job.resource_ai_agent_id == Some(agent_id)
                    || job.runner_id.is_none()
            }
        }
    }

    /// The AI command kill switch, read as a job leaves OneUptime (Node's
    /// `AiCommandKillSwitch.getClaimRefusal`): an AI command whose project
    /// turned OneUptime AI off since it was queued is failed with why -
    /// never left pending to be claimed again, never served - and the claim
    /// looks at the next job. Returns whether the job was refused.
    pub(super) fn refuse_claim_if_ai_off(&self, job: &mut RunnerJob) -> bool {
        if self
            .kill_switch
            .check_allowed(job.project_id, job.origin)
            .is_ok()
        {
            return false;
        }
        job.status = RunnerJobStatus::Failed;
        job.result = Some(failed_step_result(
            AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string(),
        ));
        true
    }

    /// Resolves ephemeral runbook secrets ONLY at claim time.
    ///
    /// CRITICAL SECURITY INVARIANT:
    /// - NEVER resolves project secrets for `AiRemediation` or `AiInvestigation` origin jobs.
    /// - NEVER resolves project secrets for `is_kubernetes_agent == true` runners.
    pub fn resolve_secrets_for_claim(
        &self,
        job: &RunnerJob,
        is_kubernetes_agent: bool,
    ) -> ResolvedJobSecrets {
        if job.origin.is_ai_origin() || is_kubernetes_agent || job.secret_variable_names.is_empty()
        {
            return ResolvedJobSecrets {
                script: job.script.clone(),
                payload: job.payload.clone(),
                secret_values: Vec::new(),
            };
        }

        // Not yet Node's (RunbookJobVariables): its variables are written
        // `{{global.variables.X}}` / `{{local.variables.X}}`, and a step that
        // names one it may not have is failed at claim, not handed over
        // with the placeholder left in.
        let secrets_map = self.project_secrets.read();
        let mut resolved_pairs: Vec<(String, String)> = Vec::new();
        for name in &job.secret_variable_names {
            if let Some(val) = secrets_map.get(&(job.project_id, name.clone())) {
                resolved_pairs.push((name.clone(), val.clone()));
            }
        }
        drop(secrets_map);

        let mut script = job.script.clone();
        let mut payload = job.payload.clone();
        let mut secret_values = Vec::new();
        for (name, val) in resolved_pairs {
            let needle = format!("{{{{variables.{name}}}}}");
            script = script.replace(&needle, &val);
            substitute_json_strings(&mut payload, &needle, &val);
            if !val.is_empty() {
                secret_values.push(val);
            }
        }

        ResolvedJobSecrets {
            script,
            payload,
            secret_values,
        }
    }

    /// Renews a claimed/running job's 30s lease.
    /// Returns `Ok(Some(stop_reason))` if the AI kill switch tripped; returns
    /// `Err(EngineError::ExecutionNotFound)` if the job is missing, belongs to another agent,
    /// is terminal - cancelled with its run, say - or its lease already expired (caller
    /// responds `404`).
    pub fn heartbeat_job(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, EngineError> {
        let mut guard = self.jobs.write();
        let job = guard
            .get_mut(&job_id)
            .ok_or(EngineError::ExecutionNotFound)?;

        if !self.holds_job(job, owner_id)
            || job.status.is_terminal()
            || job.status == RunnerJobStatus::Pending
        {
            return Err(EngineError::ExecutionNotFound);
        }
        if job
            .lease_expires_at
            .is_some_and(|expires_at| now > expires_at)
        {
            job.status = RunnerJobStatus::TimedOut;
            return Err(EngineError::ExecutionNotFound);
        }

        job.status = RunnerJobStatus::Running;
        job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));

        // The AI command kill switch, read again while the agent holds the
        // job (Node's AiCommandKillSwitch.getStopReason). A cancelled run
        // needs no check of its own: its jobs are cancelled with it, so
        // their heartbeats are refused.
        Ok(self
            .kill_switch
            .check_allowed(job.project_id, job.origin)
            .err()
            .map(|_| AI_COMMANDS_OFF_STOP_MESSAGE.to_string()))
    }

    /// Records a job's terminal result with server-side double-redaction of `secret_values`
    /// and `runner_key`, then immediately enqueues a zero-delay wake job for any parent
    /// `RunbookExecution`.
    pub async fn submit_job_result(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        runner_key: Option<&str>,
        mut result: RunnerJobResult,
        now: DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        let parent_exec_id = {
            let mut guard = self.jobs.write();
            let job = guard
                .get_mut(&job_id)
                .ok_or(EngineError::ExecutionNotFound)?;
            if !self.holds_job(job, owner_id) {
                return Err(EngineError::ExecutionNotFound);
            }
            if job.status.is_terminal() || job.status == RunnerJobStatus::Pending {
                return Ok(false);
            }

            // Server-side second pass of double-redaction invariant, as
            // Node's RunnerIngress.submitJobResult and RunnerJobService
            // .submitResult do it: the secrets the job was handed and the
            // Runner key the result is sent with, hidden by redactSecretValues.
            let hidden: Vec<String> = job
                .resolved_secret_values
                .iter()
                .cloned()
                .chain(runner_key.map(str::to_string))
                .collect();
            result.output = redact_secret_values(&storable_text(&result.output), &hidden);
            result.error_message = result
                .error_message
                .as_deref()
                .map(|m| redact_secret_values(&storable_text(m), &hidden));

            job.status = if result.success {
                RunnerJobStatus::Completed
            } else {
                RunnerJobStatus::Failed
            };
            job.result = Some(result);
            job.lease_expires_at = None;
            job.resolved_secret_values.clear();
            job.runbook_execution_id
        };

        if let Some(execution_id) = parent_exec_id {
            self.wake_run(execution_id, now).await;
        }

        Ok(true)
    }

    // ========================================================================
    // Recovery Sweepers (4 Crons)
    // ========================================================================

    /// `Runbook:StartScheduledRuns` — starts every enabled runbook whose `next_scheduled_run_at <= now`.
    pub async fn sweep_start_scheduled_runs(&self, now: DateTime<Utc>) -> SweeperSummary {
        let due: Vec<(Uuid, Uuid, DateTime<Utc>, Option<i64>)> = self
            .runbooks
            .read()
            .values()
            .filter(|rb| rb.is_enabled && !rb.steps.is_empty())
            .filter_map(|rb| {
                let due_at = rb.next_scheduled_run_at.filter(|at| *at <= now)?;
                Some((rb.id, rb.project_id, due_at, rb.schedule_interval_secs))
            })
            .collect();

        let mut summary = SweeperSummary::default();
        for (rb_id, project_id, due_at, interval_secs) in due {
            let scheduled_for = due_at.to_rfc3339_opts(SecondsFormat::Millis, true);
            if let Ok(exec) = self
                .start_execution(
                    StartRunbookRequest {
                        runbook_id: rb_id,
                        project_id,
                        trigger_type: RunbookTriggerType::Schedule,
                        trigger_details: Some(Map::from_iter([(
                            "scheduledFor".to_string(),
                            json!(scheduled_for),
                        )])),
                        inputs_body: None,
                        raw_body_len: None,
                        incident_id: None,
                        alert_id: None,
                        scheduled_maintenance_id: None,
                        triggered_by_user_id: None,
                    },
                    now,
                )
                .await
            {
                // The runbook it just started from: runbooks are never removed.
                self.runbooks.write().entry(rb_id).and_modify(|rb| {
                    rb.next_scheduled_run_at = interval_secs
                        .filter(|&s| s > 0)
                        .map(|s| now + ChronoDuration::seconds(s));
                });
                summary.affected_count += 1;
                summary.affected_ids.push(exec.id);
            }
        }
        summary
    }

    /// `Runbook:TimeoutStuckExecutions` — marks `Running`/`WaitingOnRunner` executions past `stuck_after` as `Failed`.
    pub fn sweep_timeout_stuck_executions(&self, now: DateTime<Utc>) -> SweeperSummary {
        let mut summary = SweeperSummary::default();
        let mut execs_to_cancel_jobs = Vec::new();

        {
            let mut guard = self.executions.write();
            for exec in guard.values_mut() {
                if matches!(
                    exec.status,
                    RunbookExecutionStatus::Running | RunbookExecutionStatus::WaitingOnRunner
                ) && exec.stuck_after.is_some_and(|deadline| now >= deadline)
                {
                    exec.status = RunbookExecutionStatus::Failed;
                    exec.completed_at = Some(now);
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.status_message = Some(
                        "Runbook execution timed out after exceeding its stuck deadline."
                            .to_string(),
                    );
                    exec.version += 1;
                    execs_to_cancel_jobs.push(exec.id);
                    summary.affected_count += 1;
                    summary.affected_ids.push(exec.id);
                }
            }
        }

        for exec_id in execs_to_cancel_jobs {
            self.cancel_jobs_for_execution(exec_id);
        }
        summary
    }

    /// `Runbook:RequeueLostScheduledRuns` — re-enqueues `Scheduled` executions older than 5m.
    pub async fn sweep_requeue_lost_scheduled_runs(&self, now: DateTime<Utc>) -> SweeperSummary {
        let cutoff = now - ChronoDuration::milliseconds(SCHEDULED_LOST_WINDOW_MS);
        let lost: Vec<Uuid> = self
            .executions
            .read()
            .values()
            .filter(|e| e.status == RunbookExecutionStatus::Scheduled && e.created_at <= cutoff)
            .map(|e| e.id)
            .collect();

        let mut summary = SweeperSummary::default();
        for exec_id in lost {
            if self.queue_run(exec_id, Duration::ZERO, now).await.is_ok() {
                summary.affected_count += 1;
                summary.affected_ids.push(exec_id);
            }
        }
        summary
    }

    /// `Runner:UpdateLiveStatus` — marks runners silent beyond `RUNNER_ALIVE_WINDOW_MS` as `Disconnected`.
    pub fn sweep_update_live_status(&self, now: DateTime<Utc>) -> SweeperSummary {
        let cutoff = now - ChronoDuration::milliseconds(RUNNER_ALIVE_WINDOW_MS);
        let mut summary = SweeperSummary::default();
        let mut guard = self.runner_heartbeats.write();
        for (runner_id, (last_alive, status)) in guard.iter_mut() {
            if *status == RunnerConnectionStatus::Connected && *last_alive < cutoff {
                *status = RunnerConnectionStatus::Disconnected;
                summary.affected_count += 1;
                summary.affected_ids.push(*runner_id);
            }
        }
        summary
    }

    pub(super) fn record_audit(&self, entry: RunbookAuditEntry) {
        self.audit_logs.write().push(entry);
    }
}

/// Whether a step's job waits for the global Runners: no Runner of the
/// project's own is named for it, and its type is one they run.
pub(super) fn runs_on_global_runner(runner_id: Option<Uuid>, step_type: RunbookStepType) -> bool {
    runner_id.is_none() && step_type.is_global_runner_allowed()
}

/// Timeout category for a `RunnerJob` (`RunnerJobTimeoutKind` in `RunnerJobService.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StepJobTimeoutKind {
    /// Claim window elapsed before any Runner claimed the job.
    Unclaimed,
    /// Runner stopped heartbeating and its lease expired while holding the job.
    LeaseExpired,
    /// Overall execution timeout elapsed while the job was Claimed/Running.
    Overall,
}

/// How long the sweep over stuck runs waits past the time a run's step may take, and past the
/// run's last write (`STUCK_EXECUTION_GRACE_IN_MS`).
const STUCK_EXECUTION_GRACE: Duration = Duration::from_secs(5 * 60);

/// When the sweep over stuck runs gives a run up that is written at `written_at`, as Node's
/// `getStuckAfter`: when the step it is at has had all of its time. None for a run that waits for
/// a person, or that has ended.
pub(super) fn compute_execution_stuck_after(
    run: &RunbookExecution,
    written_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !matches!(
        run.status,
        RunbookExecutionStatus::Running | RunbookExecutionStatus::WaitingOnRunner
    ) {
        return None;
    }
    let at_work = run.step_executions.iter().find(|state| {
        matches!(
            state.status,
            RunbookStepExecutionStatus::Running | RunbookStepExecutionStatus::WaitingOnRunner
        )
    });
    let is_done_by = at_work.map_or(written_at, |state| {
        state.started_at.unwrap_or(written_at) + longest_step_time(&state.step)
    });
    Some(is_done_by.max(written_at) + STUCK_EXECUTION_GRACE)
}

/// The longest a step may take. One left to a Runner first waits for the Runner to take it.
fn longest_step_time(step: &RunbookStep) -> Duration {
    let limit_ms = resolve_step_timeout_ms(step.timeout_in_ms);
    Duration::from_millis(match step.step_type.known() {
        None | Some(RunbookStepType::Manual) => 0,
        Some(RunbookStepType::HttpRequest) => limit_ms,
        Some(RunbookStepType::Ai) => MAX_STEP_TIMEOUT_MS,
        Some(_) => limit_ms.saturating_add(clamp_claim_timeout_ms(step.claim_timeout_ms)),
    })
}

/// Formats `ms` as whole seconds (at least `1s`), matching Node's `describeSeconds`.
pub(super) fn describe_seconds(ms: u64) -> String {
    format!("{}s", (ms.saturating_add(500) / 1_000).max(1))
}

/// Why a runbook step's job timed out, matching Node's `describeRunnerJobTimeout`
/// (`RunnerJobService.ts`, `A4-T6-10`).
pub(super) fn describe_step_job_timeout(job: &RunnerJob, kind: StepJobTimeoutKind) -> String {
    if runs_on_global_runner(job.runner_id, job.step_type) {
        return match kind {
            StepJobTimeoutKind::Unclaimed => "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.".to_string(),
            StepJobTimeoutKind::LeaseExpired => "The global Runner running this step stopped responding. It may have restarted. Check what the step was doing before you run the runbook again, or pick one of your own Runners for the step.".to_string(),
            StepJobTimeoutKind::Overall => format!(
                "This step did not finish within its execution timeout ({}) on a global Runner, which runs a step for {} minutes at most. Make the script finish sooner, raise the step's timeout, or pick one of your own Runners for the step.",
                describe_seconds(job.timeout_in_ms),
                GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS / 60_000
            ),
        };
    }
    match kind {
        StepJobTimeoutKind::Unclaimed => "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.".to_string(),
        StepJobTimeoutKind::LeaseExpired => "The runbook agent stopped responding while this step was running. The agent may have crashed or lost its network connection — check that it is still online, then try running the runbook again.".to_string(),
        StepJobTimeoutKind::Overall => "This step ran longer than the allowed execution window. Increase the timeout on the step or make the script complete faster.".to_string(),
    }
}

/// A runbook pass counted in OneUptime's own metrics, as Node's `RunRunbook` counted each
/// (`recordExecutionMetric`): by how the run stood when the pass ended (`completed`, `failed`,
/// `waiting` for a person or a runner, `cancelled`, also when another process ended it), and how
/// long the pass took. A pass that failed to run is not counted, as Node counted none.
pub(super) fn count_execution_pass(
    exec: &RunbookExecution,
    ended_elsewhere: bool,
    started: Instant,
) {
    let outcome = match exec.status {
        // Another process ended it (`hasReachedTerminalState`), cancelled or failed.
        _ if ended_elsewhere => "cancelled",
        RunbookExecutionStatus::Completed => "completed",
        RunbookExecutionStatus::Cancelled => "cancelled",
        RunbookExecutionStatus::Failed => "failed",
        RunbookExecutionStatus::WaitingForManualStep
        | RunbookExecutionStatus::WaitingOnRunner
        | RunbookExecutionStatus::Running
        | RunbookExecutionStatus::Scheduled => "waiting",
    };
    automation::record(
        &automation::RUNBOOK_EXECUTION_COUNT,
        &automation::RUNBOOK_EXECUTION_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[("outcome", outcome)],
    );
}

/// A step counted in OneUptime's own metrics (`recordStepMetric`): by its type and `outcome`
/// (`completed`, `failed`, or `waiting` for a person or a runner), timed from `started`, when
/// the pass took the step up.
pub(super) fn count_step(step_type: &AuthoredStepType, outcome: &str, started: Instant) {
    let step_type = step_type.known().map_or("unknown", RunbookStepType::name);
    automation::record(
        &automation::RUNBOOK_STEP_COUNT,
        &automation::RUNBOOK_STEP_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[("runbook.step.type", step_type), ("outcome", outcome)],
    );
}

/// Records what a step came back with, as Node's runExecution does.
pub(super) fn record_step_result(
    state: &mut RunbookStepExecutionState,
    result: RunnerJobResult,
    now: DateTime<Utc>,
    started: Instant,
) {
    count_step(
        &state.step.step_type,
        if result.success {
            "completed"
        } else {
            "failed"
        },
        started,
    );
    state.status = if result.success {
        RunbookStepExecutionStatus::Completed
    } else {
        RunbookStepExecutionStatus::Failed
    };
    state.output = Some(result.output);
    state.structured_output = result.structured_output;
    state.exit_code = result.exit_code;
    state.error_message = result.error_message;
    state.completed_at = Some(now);
}

/// A finished job's result as the step records it, Node's `toStepResult`
/// (StepExecutors.ts): the job succeeded or it did not, its output keeps
/// its first 50 000 bytes, and a failure says why - the Runner's error,
/// else the exit code, else the status the job ended in.
pub(super) fn step_result_of_job(job: &RunnerJob) -> RunnerJobResult {
    let reported = job.result.clone().unwrap_or(RunnerJobResult {
        success: false,
        output: String::new(),
        structured_output: None,
        exit_code: None,
        error_message: None,
    });
    let success = job.status == RunnerJobStatus::Completed;
    let error_message = (!success).then(|| {
        reported
            .error_message
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| match reported.exit_code {
                Some(code) => format!("Exit code {code}"),
                None => format!("Step ended with status {:?}", job.status),
            })
    });
    RunnerJobResult {
        success,
        output: truncate_step_output(&reported.output),
        structured_output: reported.structured_output,
        exit_code: reported.exit_code,
        error_message,
    }
}

/// Longest failure reason a run keeps, in UTF-16 units: Node's
/// `ColumnLength.LongText`, the failure reason column's varchar(500).
pub(super) const FAILURE_REASON_MAX_UTF16_UNITS: usize = 500;

/// Node's `truncateLongText` (TruncateColumnValue.ts): at most 500 UTF-16
/// units, a character the cut would split in two left out whole.
pub(super) fn truncate_long_text(text: &str) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= FAILURE_REASON_MAX_UTF16_UNITS
        })
        .collect()
}

/// Why a run failed, as Node's markExecutionFailed says it: the first step
/// that failed and was not allowed to, and its error; `None` when there is
/// no such step.
pub(super) fn failure_reason(exec: &RunbookExecution) -> Option<String> {
    exec.step_executions
        .iter()
        .find(|state| {
            state.status == RunbookStepExecutionStatus::Failed && !state.step.continue_on_error
        })
        .map(|state| {
            truncate_long_text(&format!(
                "Step \"{}\" failed: {}",
                state.step.name,
                state.error_message.as_deref().unwrap_or("unknown error")
            ))
        })
}

pub(super) fn substitute_json_strings(val: &mut Value, needle: &str, replacement: &str) {
    match val {
        Value::String(s) => {
            if s.contains(needle) {
                *s = s.replace(needle, replacement);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                substitute_json_strings(item, needle, replacement);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                substitute_json_strings(v, needle, replacement);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Node's `RunnerJobService.toStorableText`: a NUL a Runner reports (a
/// rotated log, a binary a script wrote) becomes U+FFFD, for every origin,
/// before anything else reads the text. Node's other unstorable character,
/// a lone surrogate, cannot be in a Rust string.
pub(super) fn storable_text(text: &str) -> String {
    text.replace('\0', "\u{FFFD}")
}
