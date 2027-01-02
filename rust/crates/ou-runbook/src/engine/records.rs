//! Where the engine finds runbooks and what they are linked to, and keeps its runs and the jobs of
//! their steps: in PostgreSQL when a store is attached, where every process of OneUptime reads and
//! writes the same, else in its own memory. With a store, nothing of a run stays behind in the
//! process that started it or worked on it.

use super::*;

impl RunbookExecutionEngine {
    /// The runbook as it stands.
    pub(super) async fn read_runbook(&self, runbook_id: Uuid) -> Result<Runbook, EngineError> {
        let runbook = match self.attached_pg_store() {
            Some(store) => store.get_runbook(runbook_id).await?,
            None => self.get_runbook(runbook_id),
        };
        runbook.ok_or(EngineError::RunbookNotFound)
    }

    /// The kind of the first record a run is to be linked to that is not its project's.
    pub(super) async fn linked_record_of_another_project(
        &self,
        req: &StartRunbookRequest,
    ) -> Result<Option<&'static str>, EngineError> {
        let (incident, alert, maintenance) =
            (req.incident_id, req.alert_id, req.scheduled_maintenance_id);
        if let Some(store) = self.attached_pg_store() {
            return store
                .linked_record_of_another_project(req.project_id, incident, alert, maintenance)
                .await
                .map_err(|error| EngineError::LinkedRecordsUnread(error.to_string()));
        }
        let projects = self.linked_record_projects.read();
        let linked = [
            ("Incident", incident),
            ("Alert", alert),
            ("Scheduled Maintenance", maintenance),
        ];
        Ok(linked.into_iter().find_map(|(kind, id)| {
            let is_its_projects = projects.get(&id?) == Some(&req.project_id);
            (!is_its_projects).then_some(kind)
        }))
    }

    /// The run as it stands.
    pub(super) async fn read_run(
        &self,
        execution_id: Uuid,
    ) -> Result<RunbookExecution, EngineError> {
        let run = match self.attached_pg_store() {
            Some(store) => store.get_execution(execution_id).await?,
            None => self.get_execution(execution_id),
        };
        run.ok_or(EngineError::ExecutionNotFound)
    }

    /// Whether nobody wants the run to go on: somebody ended it, or it is gone.
    pub(super) async fn has_run_ended(&self, execution_id: Uuid) -> Result<bool, EngineError> {
        let status = match self.attached_pg_store() {
            Some(store) => store.get_execution_status(execution_id).await?,
            None => self
                .executions
                .read()
                .get(&execution_id)
                .map(|run| run.status),
        };
        Ok(status.is_none_or(RunbookExecutionStatus::is_terminal))
    }

    /// Keeps a run that starts.
    pub(super) async fn keep_new_run(&self, run: &RunbookExecution) -> Result<(), EngineError> {
        match self.attached_pg_store() {
            Some(store) => store.upsert_execution(run).await?,
            None => self.upsert_execution(run.clone()),
        }
        Ok(())
    }

    /// Writes how far a run is, and when the sweep for stuck runs is to look at it. Answers whether
    /// it was written: a run that has ended keeps its end, and with `read_at`, the version the run
    /// was read at, nothing is written over what somebody else did to it since.
    pub(super) async fn save_run(
        &self,
        run: &mut RunbookExecution,
        read_at: Option<u64>,
        now: DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        run.stuck_after = compute_execution_stuck_after(run, now);
        let Some(store) = self.attached_pg_store() else {
            return Ok(self.save_run_in_memory(run, read_at));
        };
        let version = store.save_execution(run, read_at).await?;
        run.version = version.unwrap_or(run.version);
        Ok(version.is_some())
    }

    fn save_run_in_memory(&self, run: &mut RunbookExecution, read_at: Option<u64>) -> bool {
        let mut runs = self.executions.write();
        let Some(kept) = runs.get_mut(&run.id).filter(|kept| {
            !kept.status.is_terminal() && read_at.is_none_or(|version| version == kept.version)
        }) else {
            return false;
        };
        run.version = kept.version + 1;
        *kept = run.clone();
        true
    }

    /// Keeps that a run waits for its step's Runner. PostgreSQL says so already: the run and its
    /// step are `Running` there, and the step's job is a row of its own.
    pub(super) fn keep_parked_run(&self, run: &mut RunbookExecution) {
        if self.attached_pg_store().is_none() {
            self.save_run_in_memory(run, None);
        }
    }

    /// The newest job the step sent, if it sent one.
    pub(super) async fn latest_step_job(
        &self,
        execution_id: Uuid,
        step_id: &str,
    ) -> Result<Option<RunnerJob>, EngineError> {
        if let Some(store) = self.attached_pg_store() {
            return Ok(store.latest_step_job(execution_id, step_id).await?);
        }
        let jobs = self.jobs.read();
        let sent = jobs
            .values()
            .filter(|job| job.runbook_execution_id == Some(execution_id) && job.step_id == step_id);
        Ok(sent.max_by_key(|job| (job.created_at, job.job_id)).cloned())
    }

    /// Keeps the job of a step for its Runner to take, until `claim_deadline` at the latest.
    pub(super) async fn keep_new_job(
        &self,
        job: &RunnerJob,
        claim_deadline: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        match self.attached_pg_store() {
            Some(store) => {
                store
                    .insert_job_if_new(job, None, Some(claim_deadline))
                    .await?;
            }
            None => self.upsert_job(job.clone(), None),
        }
        Ok(())
    }

    /// Gives up on a step's job, unless a Runner took it or answered it since it was read. Answers
    /// whether it did.
    pub(super) async fn time_job_out(
        &self,
        job: &RunnerJob,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        if let Some(store) = self.attached_pg_store() {
            return Ok(store
                .timeout_job_from_status(job.job_id, &[job.status], message, now)
                .await?);
        }
        let mut jobs = self.jobs.write();
        let Some(kept) = jobs
            .get_mut(&job.job_id)
            .filter(|kept| kept.status == job.status)
        else {
            return Ok(false);
        };
        kept.status = RunnerJobStatus::TimedOut;
        kept.result = Some(failed_step_result(message.to_owned()));
        Ok(true)
    }

    /// Calls back the jobs of a run that has ended: no Runner is to start one of them any more.
    pub(super) async fn call_back_jobs(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        match self.attached_pg_store() {
            Some(store) => {
                store.cancel_jobs_for_execution(execution_id, now).await?;
            }
            None => {
                self.cancel_jobs_for_execution(execution_id);
            }
        }
        Ok(())
    }

    /// Queues a run, to be taken on after `delay`.
    pub(super) async fn queue_run(
        &self,
        execution_id: Uuid,
        delay: Duration,
        now: DateTime<Utc>,
    ) -> Result<(), EngineError> {
        self.queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: execution_id,
                delay,
                enqueued_at: now,
            })
            .await
            .map_err(EngineError::QueueDispatchFailed)
    }

    /// Has a run go on now that a Runner answered its step's job. The answer is kept by then: a run
    /// that cannot be queued finds it at its next look.
    pub(crate) async fn wake_run(&self, execution_id: Uuid, now: DateTime<Utc>) {
        if let Err(error) = self.queue_run(execution_id, Duration::ZERO, now).await {
            tracing::error!(
                %execution_id,
                %error,
                "a runbook's run could not be queued after its Runner answered; it goes on at its next look"
            );
        }
    }
}
