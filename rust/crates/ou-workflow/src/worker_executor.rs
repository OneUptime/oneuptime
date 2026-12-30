//! `ou-workers` job executor for the `Workflow` queue (`Workflow:Run`), executing queued
//! workflow runs end-to-end through [`WorkflowEngine`].

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_workers::bullmq_cutover::WorkflowSchedules;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{CronOptions, HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::Value;

use crate::engine::{
    admit_workflow_run, EnqueuedWorkflowRun, RunJob, TimeoutJobsSweeper, WorkflowEngine,
};
use crate::run_memory::LONGEST_WAIT_MS;
use crate::run_queue::WORKFLOW_RUN_JOB_NAME;
use crate::scheduler::{
    truncate_to_minute, WorkflowScheduler, WORKFLOW_SCHEDULE_JOB_NAME, WORKFLOW_TIMEOUT_JOB_NAME,
};
use crate::types::{ExecuteWorkflowRequest, ResumeState, WorkflowError, WorkflowRunAs};

/// Executes queued `Workflow:Run` jobs from `ou_workers::WorkerRuntime` using [`WorkflowEngine`].
#[derive(Clone)]
pub struct WorkflowJobExecutor {
    engine: Arc<WorkflowEngine>,
}

impl fmt::Debug for WorkflowJobExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowJobExecutor")
            .field("timeout_ms", &self.engine.config.workflow_timeout_ms)
            .finish()
    }
}

impl WorkflowJobExecutor {
    /// Creates a `WorkflowJobExecutor` backed by `engine`, whose settings say how long a run may
    /// take.
    pub fn new(engine: Arc<WorkflowEngine>) -> Self {
        Self { engine }
    }

    /// Registers this executor on `runtime` for:
    /// - [`WORKFLOW_RUN_JOB_NAME`] (`"Workflow:Run"`) and `"Workflow"` queue fallback
    /// - [`WORKFLOW_TIMEOUT_JOB_NAME`] (`"Workflow:TimeoutJobs"`), replacing the raw SQL handler
    ///   with [`TimeoutJobsSweeper`] (`#14457` Finding 4)
    /// - [`WORKFLOW_SCHEDULE_JOB_NAME`] (`"Workflow:RunScheduledWorkflows"`), a 1-minute cron
    ///   job on [`QueueName::Workflow`] that evaluates and enqueues due scheduled workflows
    ///   (`#14457` Finding 2)
    ///
    /// Also marks [`QueueName::Workflow`] as worked. The engine ends a run whose time is up and
    /// saves its log, so its job may take as long as the engine lets it, and as long as it may
    /// wait for memory, which is not counted as its time.
    pub fn register_on(self: &Arc<Self>, runtime: &WorkerRuntime) {
        let run_ms = self.engine.config.workflow_timeout_ms;
        let job_timeout_ms = run_ms.saturating_add(LONGEST_WAIT_MS);
        runtime.dictionary().register_handler(
            WORKFLOW_RUN_JOB_NAME,
            Some(job_timeout_ms),
            Arc::clone(self) as Arc<dyn WorkerJobHandler>,
        );
        runtime.dictionary().register_handler(
            crate::engine::WORKFLOW_QUEUE_NAME,
            Some(job_timeout_ms),
            Arc::clone(self) as Arc<dyn WorkerJobHandler>,
        );
        let timeout_handler: Arc<dyn WorkerJobHandler> = Arc::new(WorkflowTimeoutJobsHandler {
            engine: Arc::clone(&self.engine),
        });
        runtime.dictionary().register_handler(
            WORKFLOW_TIMEOUT_JOB_NAME,
            Some(300_000),
            timeout_handler,
        );
        let schedule_handler: Arc<dyn WorkerJobHandler> = Arc::new(WorkflowScheduleTickHandler {
            engine: Arc::clone(&self.engine),
        });
        let mut cron_opts = CronOptions::new("* * * * *");
        cron_opts.queue_name = Some(QueueName::Workflow);
        cron_opts.timeout_ms = Some(60_000);
        cron_opts.allow_overlap = false;
        cron_opts.domain = "Workflow".to_string();
        runtime.dictionary().register_cron(
            WORKFLOW_SCHEDULE_JOB_NAME,
            cron_opts,
            schedule_handler,
            runtime.config().disable_queue_workers,
            &runtime.config().worker_queues,
            false,
        );
        runtime.also_work(QueueName::Workflow);
    }

    /// Parses either a `WorkerRuntime` job envelope (`{ jobName: "Workflow:Run", data: { ... } }`)
    /// or a bare [`ExecuteWorkflowRequest`] JSON payload into an [`ExecuteWorkflowRequest`].
    pub fn parse_job_payload(payload: &Value) -> Result<ExecuteWorkflowRequest, HandlerError> {
        let inner = job_data(payload);

        // Try direct serde deserialization first (handles full ExecuteWorkflowRequest shapes).
        if let Ok(req) = ExecuteWorkflowRequest::from_job(inner) {
            if !req.workflow_id.trim().is_empty() {
                return Ok(req);
            }
        }

        // Fall back to Node's `buildWorkflowRunJobData` field mapping (`workflowId`,
        // `workflowLogId`, `data`, `callChain`, `runOnlyComponentId`, `isTestRun`,
        // `resumeState`, `callerRunAs`).
        let workflow_id = inner
            .get("workflowId")
            .or_else(|| inner.get("workflow_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                HandlerError::Failed(
                    "Workflow:Run job payload is missing required 'workflowId'".to_owned(),
                )
            })?
            .to_owned();

        let workflow_log_id = inner
            .get("workflowLogId")
            .or_else(|| inner.get("workflow_log_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let data = inner
            .get("data")
            .map_or_else(|| JsObject::new().into(), JsValue::from);

        let call_chain: Vec<String> = inner
            .get("callChain")
            .or_else(|| inner.get("call_chain"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let record_trigger_chain: Vec<String> = inner
            .get("recordTriggerChain")
            .or_else(|| inner.get("record_trigger_chain"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let run_only_component_id = inner
            .get("runOnlyComponentId")
            .or_else(|| inner.get("run_only_component_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let is_test_run = inner
            .get("isTestRun")
            .or_else(|| inner.get("is_test_run"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let resume_state: Option<ResumeState> = inner
            .get("resumeState")
            .or_else(|| inner.get("resume_state"))
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| {
                HandlerError::failed_because(format!("Invalid workflow resumeState: {e}"), &e)
            })?;

        let caller_run_as: Option<WorkflowRunAs> = inner
            .get("callerRunAs")
            .or_else(|| inner.get("caller_run_as"))
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| {
                HandlerError::failed_because(format!("Invalid workflow callerRunAs: {e}"), &e)
            })?;

        let timeout_ms = inner
            .get("timeoutMs")
            .or_else(|| inner.get("timeout_ms"))
            .and_then(Value::as_u64);

        let is_dry_run = inner
            .get("isDryRun")
            .or_else(|| inner.get("is_dry_run"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let started_by_user_id = inner
            .get("startedByUserId")
            .or_else(|| inner.get("started_by_user_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        // `data["failOnUnresolvedReferences"] === true`.
        let fail_on_unresolved_references =
            inner.get("failOnUnresolvedReferences") == Some(&Value::Bool(true));

        let mut req = ExecuteWorkflowRequest {
            workflow_id,
            workflow_log_id,
            data,
            resume_state,
            is_test_run,
            is_dry_run,
            pinned_step_outputs: Default::default(),
            call_chain,
            record_trigger_chain,
            caller_run_as,
            run_only_component_id,
            timeout_ms,
            started_by_user_id,
            fail_on_unresolved_references,
        };
        req.take_exact_values(inner);
        Ok(req)
    }

    /// Why the run `req` asks for may not start, if it may not: its workflow is gone, archived or
    /// off, or its project is blocked or its plan used up. One that may gets its log row.
    async fn keep_out(
        &self,
        req: &mut ExecuteWorkflowRequest,
    ) -> Result<Option<String>, HandlerError> {
        match admit_workflow_run(self.engine.store.as_ref(), req).await {
            Ok(EnqueuedWorkflowRun::Scheduled { .. }) => Ok(None),
            Ok(EnqueuedWorkflowRun::RefusedByPlan { refusal, .. }) => Ok(Some(refusal)),
            Err(
                why @ (WorkflowError::NotFound(_)
                | WorkflowError::BadData(_)
                | WorkflowError::ProjectBlocked(_)),
            ) => Ok(Some(why.to_string())),
            Err(err) => Err(HandlerError::caused_by(&err)),
        }
    }

    /// Whether the run that a schedule queued ahead comes so late that another stands for it
    /// ([`WorkflowScheduler::is_passed_over`]).
    async fn is_passed_over(
        &self,
        req: &ExecuteWorkflowRequest,
        payload: &Value,
    ) -> Result<bool, HandlerError> {
        let Some(due_at) = due_at(payload) else {
            return Ok(false);
        };
        let store = self.engine.store.as_ref();
        WorkflowScheduler::is_passed_over(store, &req.workflow_id, due_at, Utc::now())
            .await
            .map_err(|err| HandlerError::caused_by(&err))
    }

    async fn execute_payload(&self, ctx: &WorkerJobContext) -> Result<String, HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Workflow:Run job deadline passed before execution started".to_owned(),
            ));
        }
        let mut req = Self::parse_job_payload(&ctx.payload)?;
        // A schedule's run is let in when it starts: nothing was written for it before.
        if req.workflow_log_id.is_none() {
            if self.is_passed_over(&req, &ctx.payload).await? {
                return Ok(format!(
                    "workflow {} did not run: a later time of its schedule has come",
                    req.workflow_id
                ));
            }
            if let Some(why) = self.keep_out(&mut req).await? {
                tracing::info!(workflow_id = %req.workflow_id, "A scheduled run did not start: {why}");
                return Ok(format!("workflow {} did not run: {why}", req.workflow_id));
            }
        }
        let job = RunJob {
            is_resume: job_data(&ctx.payload)
                .get("isResume")
                .and_then(Value::as_bool),
            was_cut_off: ctx
                .payload
                .get("stalledCounter")
                .and_then(Value::as_u64)
                .is_some_and(|stalls| stalls > 0),
        };
        let ran = self.engine.execute_job(req, job).await;
        let log = ran.map_err(|err| match err {
            WorkflowError::Timeout(msg) => HandlerError::Timeout(msg),
            other => HandlerError::caused_by(&other),
        })?;
        Ok(format!(
            "workflow {} log {} finished with status {:?}",
            log.workflow_id, log.id, log.workflow_status
        ))
    }
}

/// What a job on the `Workflow` queue carries for its run: the `data` of its envelope, or the
/// whole payload of one without an envelope.
fn job_data(payload: &Value) -> &Value {
    let is_envelope = payload.get("jobName").is_some()
        || (payload.get("workflowId").is_none() && payload.get("workflow_id").is_none());
    payload
        .get("data")
        .filter(|data| is_envelope && data.is_object())
        .unwrap_or(payload)
}

#[async_trait]
impl WorkflowSchedules for WorkflowJobExecutor {
    async fn take_over(
        &self,
        workflow_id: &str,
        schedule: &str,
        due_at: DateTime<Utc>,
    ) -> Result<(), HandlerError> {
        let store = self.engine.store.as_ref();
        WorkflowScheduler::take_over(store, workflow_id, schedule, due_at)
            .await
            .map_err(|err| {
                HandlerError::failed_because(
                    format!("The schedule of the workflow {workflow_id}: {err}"),
                    &err,
                )
            })
    }
}

#[async_trait]
impl WorkerJobHandler for WorkflowJobExecutor {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.execute_payload(&ctx).await.map(|_| ())
    }
}

#[async_trait]
impl DomainJobExecutor for WorkflowJobExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let summary = self.execute_payload(ctx).await?;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary,
        })
    }
}

/// Runs [`TimeoutJobsSweeper`] as the `Workflow:TimeoutJobs` handler (`#14457` Finding 4).
#[derive(Debug)]
struct WorkflowTimeoutJobsHandler {
    engine: Arc<WorkflowEngine>,
}

#[async_trait]
impl WorkerJobHandler for WorkflowTimeoutJobsHandler {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Workflow:TimeoutJobs deadline passed before sweep started".to_owned(),
            ));
        }
        let sweeper = TimeoutJobsSweeper {
            workflow_timeout_ms: self.engine.config.workflow_timeout_ms,
            ..TimeoutJobsSweeper::default()
        };
        let report = sweeper
            .run_once(self.engine.store.as_ref(), Utc::now())
            .await
            .map_err(|err| HandlerError::caused_by(&err))?;
        let total =
            report.scheduled_timed_out + report.waiting_timed_out + report.running_timed_out;
        if total > 0 {
            tracing::info!(
                scheduled = report.scheduled_timed_out,
                waiting = report.waiting_timed_out,
                running = report.running_timed_out,
                "Workflow:TimeoutJobs swept stuck workflow runs"
            );
        }
        Ok(())
    }
}

/// Runs [`WorkflowScheduler::tick`] every minute as `Workflow:RunScheduledWorkflows`
/// (`#14457` Finding 2).
#[derive(Debug)]
struct WorkflowScheduleTickHandler {
    engine: Arc<WorkflowEngine>,
}

#[async_trait]
impl WorkerJobHandler for WorkflowScheduleTickHandler {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Workflow:RunScheduledWorkflows deadline passed before tick started".to_owned(),
            ));
        }
        let (store, queue) = (self.engine.store.as_ref(), self.engine.queue.as_ref());
        // The clock of the server that queued the tick may be ahead of this one's.
        let now = Utc::now().max(due_at(&ctx.payload).unwrap_or_default());
        let report = match late_since(&ctx.payload, now) {
            Some(due_at) => WorkflowScheduler::tick_late(store, queue, due_at, now).await,
            None => WorkflowScheduler::tick(store, queue, now).await,
        }
        .map_err(|err| HandlerError::caused_by(&err))?;
        if report.enqueued > 0 || report.failed > 0 || report.refused_by_plan > 0 {
            tracing::info!(
                evaluated = report.evaluated,
                due = report.due,
                enqueued = report.enqueued,
                refused_by_plan = report.refused_by_plan,
                skipped_invalid_cron = report.skipped_invalid_cron,
                failed = report.failed,
                "Workflow:RunScheduledWorkflows tick completed"
            );
        }
        Ok(())
    }
}

/// When the job of `payload` was due.
fn due_at(payload: &Value) -> Option<DateTime<Utc>> {
    let due_at = payload.get("dueAt").and_then(Value::as_str)?;
    Some(DateTime::parse_from_rfc3339(due_at).ok()?.to_utc())
}

/// When the tick of `payload` was due, if that was another minute than `now`, or the scheduler
/// queued it late.
fn late_since(payload: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let due_at = due_at(payload)?;
    let is_late = payload.get("isLate").and_then(Value::as_bool) == Some(true);
    (is_late || truncate_to_minute(due_at) < truncate_to_minute(now)).then_some(due_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{PgWorkflowQueue, QueuedWorkflowJob};
    use chrono::TimeDelta;
    use serde_json::json;

    /// What a server queues for a run that a Node.js release had left waiting, as `ou-workers`
    /// tests that it does.
    const HANDED_OVER_RUN: &str =
        include_str!("../../ou-workers/tests/fixtures/node_workflow_run_handed_over.json");

    #[test]
    fn a_run_that_a_node_release_left_is_read_as_it_was_started(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let run = WorkflowJobExecutor::parse_job_payload(&serde_json::from_str(HANDED_OVER_RUN)?)?;
        assert_eq!(run.workflow_id, "0a5a4bd1-0d0e-4b4e-9f3a-1f00000000a1");
        assert_eq!(
            run.workflow_log_id.as_deref(),
            Some("0a5a4bd1-0d0e-4b4e-9f3a-1f00000000c1")
        );
        assert_eq!(run.data, json!({ "webhook": { "body": { "order": 7 } } }));
        assert!(run.is_test_run);
        assert_eq!(
            run.started_by_user_id.as_deref(),
            Some("0a5a4bd1-0d0e-4b4e-9f3a-1f00000000d1")
        );
        Ok(())
    }

    #[test]
    fn a_tick_is_late_when_its_minute_has_passed_or_the_scheduler_says_so() {
        let due_at = DateTime::from_timestamp(1_797_330_900, 0).unwrap_or_default();
        let tick = |is_late: bool| {
            let mut payload = json!({ "dueAt": due_at.to_rfc3339() });
            if is_late {
                payload["isLate"] = json!(true);
            }
            payload
        };
        let soon = due_at + TimeDelta::seconds(3);
        assert_eq!(late_since(&tick(false), soon), None);
        assert_eq!(late_since(&tick(true), soon), Some(due_at));
        let a_minute_on = due_at + TimeDelta::seconds(61);
        assert_eq!(late_since(&tick(false), a_minute_on), Some(due_at));
        assert_eq!(late_since(&json!({}), a_minute_on), None);
    }

    #[test]
    fn pg_workflow_queue_wraps_job_name_and_executor_parses_both_shapes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let req = ExecuteWorkflowRequest {
            workflow_id: "11111111-1111-4111-8111-111111111111".to_owned(),
            workflow_log_id: None,
            data: json!({ "source": "manual" }).into(),
            resume_state: None,
            is_test_run: true,
            is_dry_run: false,
            pinned_step_outputs: Default::default(),
            call_chain: vec![],
            caller_run_as: None,
            run_only_component_id: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            started_by_user_id: Some("22222222-2222-4222-8222-222222222222".to_owned()),
            record_trigger_chain: Vec::new(),
        };
        let enq = PgWorkflowQueue::build_enqueue_job(&QueuedWorkflowJob {
            request: req.clone(),
            delay_ms: 0,
            idempotency_key: None,
            is_resume: false,
        });
        assert_eq!(enq.payload["jobName"], WORKFLOW_RUN_JOB_NAME);
        let parsed_wrapped =
            WorkflowJobExecutor::parse_job_payload(&enq.payload).map_err(|e| format!("{e:?}"))?;
        assert_eq!(parsed_wrapped.workflow_id, req.workflow_id);
        assert!(parsed_wrapped.is_test_run);
        assert_eq!(parsed_wrapped.started_by_user_id, req.started_by_user_id);
        assert_eq!(parsed_wrapped.data, json!({ "source": "manual" }));

        // Bare ExecuteWorkflowRequest with an object `data` field must not unwrap into `data`.
        let bare = serde_json::to_value(&req)?;
        let parsed_bare =
            WorkflowJobExecutor::parse_job_payload(&bare).map_err(|e| format!("{e:?}"))?;
        assert_eq!(parsed_bare.workflow_id, req.workflow_id);
        assert!(parsed_bare.is_test_run);
        assert_eq!(parsed_bare.started_by_user_id, req.started_by_user_id);
        Ok(())
    }
}
