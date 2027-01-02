//! How the engine starts, runs and ends a workflow, held to Node's
//! `RunWorkflow` where the Rust engine follows it.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_db_pg::trial_features::{TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::DbError;
use ou_runtime::app_metrics::automation::{
    WORKFLOW_COMPONENT_COUNT, WORKFLOW_COMPONENT_DURATION, WORKFLOW_RUN_COUNT,
    WORKFLOW_RUN_DURATION,
};
use ou_runtime::faults::ENDED_ON_OWN_FAULT;
use ou_runtime::shared_memory::SharedMemory;
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler as _};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workflow::engine::{
    DRY_RUN_STARTED_LINE, MAX_TRIGGER_VALUES_LENGTH, NO_STEPS_TO_RUN_MESSAGE,
    RESUME_STATE_NOT_FOUND_MESSAGE, WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE,
    WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE, WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE,
    WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE, WORKFLOW_TURNED_OFF_MESSAGE,
};
use ou_workflow::principal::RunPrincipal;
use ou_workflow::run_memory::RunMemory;
use ou_workflow::StepLog;
use ou_workflow::{
    default_dns_lookup, enqueue_workflow_run, ApprovalDecision, ApprovalStore, BaseModelStore,
    ChildWorkflowInvoker, ComponentRegistry, ComponentRunContext, ExecuteWorkflowRequest,
    InMemoryBaseModelStore, InMemoryWorkflowQueue, InMemoryWorkflowStore, IntegrationBackend,
    KeptSchedule, LiveIntegrationBackend, RecordingIntegrationBackend, ResumeState,
    ScheduledWorkflow, WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowError,
    WorkflowGraph, WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus,
    WorkflowStepTrace, WorkflowStepTraceWarning, WorkflowStore, WorkflowVariable,
};
use ou_workflow::{
    PgWorkflowQueue, QueuedWorkflowJob, TimeoutJobsSweeper, WorkflowJobExecutor, WorkflowQueue,
    WorkflowScheduler, WORKFLOW_QUEUE_NAME, WORKFLOW_RUN_JOB_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Barrier;

use crate::resume_state::Pager;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) fn node(id: &str, component_id: &str, args: Value) -> WorkflowNode {
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger: component_id == "manual",
        arguments: args.as_object().cloned().unwrap_or_default(),
        title: None,
    }
}

pub(crate) fn edge(from: &str, port: &str, to: &str) -> WorkflowEdge {
    WorkflowEdge {
        source_node_id: from.to_string(),
        source_port_id: port.to_string(),
        target_node_id: to.to_string(),
    }
}

pub(crate) fn workflow(
    id: &str,
    nodes: Vec<WorkflowNode>,
    edges: Vec<WorkflowEdge>,
) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        project_id: "project".to_string(),
        name: id.to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph { nodes, edges },
    }
}

pub(crate) fn request(workflow_id: &str) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: workflow_id.to_string(),
        workflow_log_id: None,
        data: json!({}).into(),
        is_test_run: false,
        is_dry_run: false,
        call_chain: Vec::new(),
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: None,
        caller_run_as: None,
        timeout_ms: None,
        fail_on_unresolved_references: false,
        record_trigger_chain: Vec::new(),
    }
}

pub(crate) fn log_record(id: &str, workflow_id: &str, status: WorkflowStatus) -> WorkflowLogRecord {
    let now = Utc::now();
    WorkflowLogRecord {
        id: id.to_string(),
        project_id: "project".to_string(),
        workflow_id: workflow_id.to_string(),
        workflow_status: status,
        logs: String::new(),
        step_trace: WorkflowStepTrace::default(),
        trigger_values: json!({}).into(),
        resume_data: None,
        resume_at: None,
        created_at: now,
        started_at: None,
        updated_at: now,
        completed_at: None,
        started_by_user_id: None,
        run_as: WorkflowRunAs::Default,
        run_as_given_by_user_id: None,
        run_as_given_by_api_key_id: None,
        run_as_given_by_api_key_name: None,
        is_test_run: false,
        is_dry_run: false,
    }
}

pub(crate) fn engine_with(
    workflows: Vec<WorkflowDefinition>,
) -> (WorkflowEngine, Arc<InMemoryWorkflowStore>) {
    let store = Arc::new(InMemoryWorkflowStore::default());
    for definition in workflows {
        store.upsert_workflow(definition);
    }
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, queue as _);
    (engine, store)
}

/// The steps a run took, in order.
fn steps(log: &WorkflowLogRecord) -> Vec<&str> {
    log.step_trace
        .iter()
        .map(|entry| entry.node_id.as_str())
        .collect()
}

/// The lines of a run's log, without the time each was written at.
pub(crate) fn said(log: &WorkflowLogRecord) -> Vec<&str> {
    lines_of(&log.logs)
}

/// The lines step `id` wrote while it ran, the first time it did.
pub(crate) fn wrote<'l>(log: &'l WorkflowLogRecord, id: &str) -> Vec<&'l str> {
    lines_of_step(&log.logs, id)
}

pub(crate) fn lines_of(logs: &str) -> Vec<&str> {
    logs.lines()
        .map(|line| line.split_once(" UTC: ").map_or(line, |(_, text)| text))
        .collect()
}

pub(crate) fn lines_of_step<'l>(logs: &'l str, id: &str) -> Vec<&'l str> {
    let started = format!("Component Logs: {id}");
    let ended = format!("Completed Execution Component: {id}");
    let lines = lines_of(logs).into_iter();
    lines
        .skip_while(|line| *line != started)
        .skip(1)
        .take_while(|line| *line != ended)
        .collect()
}

/// Why the run stopped, as its trace says it when no step does.
fn why_it_stopped(log: &WorkflowLogRecord) -> Option<&str> {
    log.step_trace.run_error_message.as_deref()
}

/// An integration backend that takes its time.
#[derive(Debug)]
pub(crate) struct SlowBackend(pub(crate) Duration);

#[async_trait]
impl IntegrationBackend for SlowBackend {
    async fn execute_integration(
        &self,
        _component_id: &str,
        _project_id: &str,
        _args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        tokio::time::sleep(self.0).await;
        Ok(json!({}))
    }
}

/// An integration backend that ends on an error of its own.
#[derive(Debug)]
struct FaultyBackend;

#[async_trait]
impl IntegrationBackend for FaultyBackend {
    async fn execute_integration(
        &self,
        _component_id: &str,
        _project_id: &str,
        _args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    }
}

/// The in-memory store, made to take its time reading variables (so a run's
/// time can run out before its first step), to report a stuck run that is
/// gone by the time the sweeper comes to end it, to hand a run to several
/// jobs at once: each of the next reads waits at a barrier of `read_together`,
/// or to refuse runs as a project's plan does.
#[derive(Debug, Default)]
struct TestStore {
    inner: InMemoryWorkflowStore,
    variables_delay: Duration,
    gone_stuck_run: Option<String>,
    read_together: Mutex<Vec<Arc<Barrier>>>,
    plan_refusal: Mutex<Option<String>>,
}

#[async_trait]
impl WorkflowStore for TestStore {
    async fn get_workflow(&self, id: &str) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        self.inner.get_workflow(id).await
    }
    async fn find_workflow_by_webhook_key(
        &self,
        key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        self.inner.find_workflow_by_webhook_key(key).await
    }
    async fn find_workflow_by_incoming_email_key(
        &self,
        key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        self.inner.find_workflow_by_incoming_email_key(key).await
    }
    async fn find_workflows_by_triggers(
        &self,
        project_id: &str,
        trigger_ids: &[String],
    ) -> Result<Vec<WorkflowDefinition>, WorkflowError> {
        self.inner
            .find_workflows_by_triggers(project_id, trigger_ids)
            .await
    }
    async fn list_variables(
        &self,
        project_id: &str,
        workflow_id: &str,
    ) -> Result<Vec<WorkflowVariable>, WorkflowError> {
        tokio::time::sleep(self.variables_delay).await;
        self.inner.list_variables(project_id, workflow_id).await
    }
    async fn scheduled_workflows(
        &self,
        after: &str,
        limit: usize,
    ) -> Result<Vec<ScheduledWorkflow>, WorkflowError> {
        self.inner.scheduled_workflows(after, limit).await
    }
    async fn scheduled_workflow(
        &self,
        id: &str,
    ) -> Result<Option<ScheduledWorkflow>, WorkflowError> {
        self.inner.scheduled_workflow(id).await
    }
    async fn keep_schedule(
        &self,
        id: &str,
        from: &KeptSchedule,
        to: &KeptSchedule,
    ) -> Result<(), WorkflowError> {
        self.inner.keep_schedule(id, from, to).await
    }
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, WorkflowError> {
        self.inner.is_project_blocked(project_id).await
    }
    async fn check_plan_refusal(&self, _project_id: &str) -> Result<Option<String>, WorkflowError> {
        Ok(self.plan_refusal.lock().clone())
    }
    async fn save_log(&self, log: WorkflowLogRecord) -> Result<(), WorkflowError> {
        self.inner.save_log(log).await
    }
    async fn get_log(&self, id: &str) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        let log = self.inner.get_log(id).await;
        let others = self.read_together.lock().pop();
        if let Some(others) = others {
            others.wait().await;
        }
        log
    }
    async fn take_waiting_run(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        self.inner.take_waiting_run(id, now).await
    }
    async fn list_logs_for_workflow(
        &self,
        workflow_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkflowLogRecord>, WorkflowError> {
        self.inner.list_logs_for_workflow(workflow_id, limit).await
    }
    async fn find_stuck_log_ids(
        &self,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, WorkflowError> {
        let mut ids = self
            .inner
            .find_stuck_log_ids(status, cutoff, after_id, limit)
            .await?;
        if let Some(gone) = self.gone_stuck_run.clone().filter(|_| after_id.is_none()) {
            ids.insert(0, gone);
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
        self.inner
            .mark_timed_out_atomic(log_id, expected_status, log_line, clear_resume_state, now)
            .await
    }
}

#[derive(Debug)]
struct NoChildren;

#[async_trait]
impl ChildWorkflowInvoker for NoChildren {
    async fn invoke_child(&self, _id: &str, _payload: JsValue) -> Result<(), WorkflowError> {
        Err(WorkflowError::BadData(
            "no child workflows here".to_string(),
        ))
    }
}

#[tokio::test]
async fn runs_that_end_early_say_why_as_node_does() -> TestResult {
    let trigger = || node("t", "manual", json!({}));
    let (engine, store) = engine_with(vec![
        // Node reads every step's component before the run starts, so a
        // step it does not know stops the run before any step runs, even
        // one the run would never reach.
        workflow(
            "unknown",
            vec![
                trigger(),
                node("l", "log", json!({ "text": "ran" })),
                node("x", "no-such-step", json!({})),
            ],
            vec![edge("t", "success", "l")],
        ),
        // An edge to a step that is not there leads nowhere.
        workflow(
            "dangling",
            vec![trigger(), node("l", "log", json!({ "value": "ran" }))],
            vec![edge("t", "success", "ghost"), edge("t", "success", "l")],
        ),
        workflow(
            "cycle",
            vec![
                trigger(),
                node("a", "log", json!({ "text": "a" })),
                node("b", "log", json!({ "text": "b" })),
            ],
            vec![
                edge("t", "success", "a"),
                edge("a", "out", "b"),
                edge("b", "out", "a"),
            ],
        ),
    ]);
    let mut ended = Vec::new();
    for id in ["unknown", "dangling", "cycle"] {
        let log = engine.execute(request(id)).await?;
        ended.push((
            log.workflow_status,
            said(&log).last().map(ToString::to_string),
        ));
    }
    // A run waking up to a step that was taken out while it slept.
    let mut waiting = log_record("slept", "dangling", WorkflowStatus::Waiting);
    waiting.resume_data = serde_json::to_value(ResumeState {
        pending_stack: VecDeque::from(["ghost".to_string()]),
        ..ResumeState::default()
    })
    .ok();
    store.save_log(waiting).await?;
    let mut resume = request("dangling");
    resume.workflow_log_id = Some("slept".to_string());
    let log = engine.execute(resume).await?;
    ended.push((
        log.workflow_status,
        said(&log).last().map(ToString::to_string),
    ));
    let not_known = "Metadata not found for no-such-step";
    let unknown = engine.execute(request("unknown")).await?;
    assert_eq!(
        (said(&unknown), steps(&unknown).len()),
        (vec![not_known], 0)
    );
    assert_eq!(why_it_stopped(&unknown), Some(not_known));
    // A run waking up finds it the same way, and does not go on.
    let mut waiting = log_record("waiting", "unknown", WorkflowStatus::Waiting);
    waiting.resume_data = serde_json::to_value(ResumeState {
        pending_stack: VecDeque::from(["l".to_string()]),
        ..ResumeState::default()
    })
    .ok();
    store.save_log(waiting).await?;
    let mut resume = request("unknown");
    resume.workflow_log_id = Some("waiting".to_string());
    let woken = engine.execute(resume).await?;
    assert_eq!(
        (woken.workflow_status, said(&woken), steps(&woken).len()),
        (WorkflowStatus::Error, vec![not_known], 0)
    );
    assert!(woken.resume_data.is_none() && woken.completed_at.is_some());
    let line = |text: &str| (WorkflowStatus::Error, Some(text.to_string()));
    assert_eq!(
        ended,
        [
            line(not_known),
            (
                WorkflowStatus::Success,
                Some("Executing Port: Out".to_string())
            ),
            line("Cyclic Workflow Detected. Cannot execute a when it has already been executed."),
            line("Component with ID ghost not found."),
        ]
    );

    // The registry refuses a component it does not have in the same words.
    let mut logs = StepLog::default();
    let policy = ou_http_kit::SsrfPolicy::default();
    let runner = ou_sandbox::SandboxRunner::new();
    let principal = RunPrincipal::default();
    let mut ctx = ComponentRunContext {
        project_id: "project",
        workflow_id: "unknown",
        workflow_name: None,
        workflow_log_id: "log",
        node_id: "x",
        is_resume: false,
        started_by_user_id: None,
        remaining_workflow_ms: 1_000,
        script_timeout_ms: 1_000,
        configured_arguments: None,
        now: Utc::now(),
        ssrf_policy: &policy,
        dns_lookup: default_dns_lookup(),
        sandbox_http_bridge: None,
        sandbox_runner: &runner,
        principal: &principal,
        model_store: Arc::new(InMemoryBaseModelStore::default()),
        approval_store: Arc::new(ApprovalStore::default()),
        integration_backend: Arc::new(RecordingIntegrationBackend::default()),
        child_invoker: Arc::new(NoChildren),
        logs: &mut logs,
        memory: &RunMemory::default(),
    };
    let refused = ComponentRegistry::default()
        .execute("no-such-step", &JsObject::new(), &mut ctx)
        .await
        .map_err(|err| err.to_string());
    assert_eq!(
        refused.err().as_deref(),
        Some("Component no-such-step not found")
    );
    Ok(())
}

#[tokio::test]
async fn a_run_out_of_time_says_so_as_node_does() -> TestResult {
    let timed_out = |ms: u64| {
        [
            format!("Workflow execution time was more than {ms}ms and workflow timed-out."),
            "Workflow Timed out.".to_string(),
        ]
    };

    // Out of time before the first step.
    let store = Arc::new(TestStore {
        variables_delay: Duration::from_millis(50),
        ..TestStore::default()
    });
    store.inner.upsert_workflow(workflow(
        "slow-start",
        vec![node("t", "manual", json!({}))],
        Vec::new(),
    ));
    let engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as _,
        Arc::new(InMemoryWorkflowQueue::default()) as _,
    );
    let mut slow_start = request("slow-start");
    slow_start.timeout_ms = Some(5);
    let log = engine.execute(slow_start).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Timeout);
    let lines = timed_out(5);
    assert_eq!(said(&log), lines);
    assert!(log.step_trace.is_empty());
    assert_eq!(why_it_stopped(&log), Some(lines[0].as_str()));

    // Out of time during a step.
    let (mut engine, _) = engine_with(vec![workflow(
        "slow-step",
        vec![
            node("t", "manual", json!({})),
            node("mail", "send-email", json!({ "to": "a@example.com" })),
        ],
        vec![edge("t", "success", "mail")],
    )]);
    engine.integration_backend = Arc::new(SlowBackend(Duration::from_millis(400)));
    let mut slow_step = request("slow-step");
    slow_step.timeout_ms = Some(200);
    let log = engine.execute(slow_step).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Timeout);
    let lines = timed_out(200);
    assert!(said(&log).ends_with(&lines.each_ref().map(String::as_str)));
    // The step had done its work when there was no time left for another: the trace says both.
    assert_eq!(steps(&log), ["t", "mail"]);
    let slow = log.step_trace.last().ok_or("no last step")?;
    assert_eq!(slow.status, "Success");
    assert!(slow.duration_in_ms >= 400 && slow.completed_at > slow.started_at);
    assert_eq!(why_it_stopped(&log), Some(lines[0].as_str()));
    Ok(())
}

#[tokio::test]
async fn a_run_whose_step_ends_on_an_error_of_the_servers_own_fails_at_once() -> TestResult {
    let mail = |id: &str| node(id, "send-email", json!({ "to": "a@example.com" }));
    let nodes = vec![node("t", "manual", json!({})), mail("mail"), mail("after")];
    let edges = vec![
        edge("t", "success", "mail"),
        edge("mail", "success", "after"),
    ];
    let (mut engine, store) = engine_with(vec![workflow("faulty", nodes, edges)]);
    engine.integration_backend = Arc::new(FaultyBackend);
    let log = engine.execute(request("faulty")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    assert_eq!(said(&log).last(), Some(&ENDED_ON_OWN_FAULT));
    assert_eq!(steps(&log), ["t", "mail"]);
    let failed = log.step_trace.last().ok_or("no last step")?;
    assert_eq!(failed.status, "Error");
    assert_eq!(failed.error_message.as_deref(), Some(ENDED_ON_OWN_FAULT));
    let kept = store.get_log(&log.id).await?.ok_or("the run's row")?;
    assert_eq!(kept.workflow_status, WorkflowStatus::Error);
    assert!(kept.completed_at.is_some());
    Ok(())
}

#[tokio::test]
async fn steps_failing_with_nothing_on_their_error_output_fail_the_run() -> TestResult {
    let bad_json = |id: &str| node(id, "text-to-json", json!({ "text": "{not json" }));
    let mut titled = bad_json("one");
    titled.title = Some("Read the payload".to_string());
    let (engine, _) = engine_with(vec![
        workflow(
            "single",
            vec![node("t", "manual", json!({})), titled],
            vec![edge("t", "success", "one")],
        ),
        workflow(
            "both",
            vec![
                node("t", "manual", json!({})),
                bad_json("one"),
                bad_json("two"),
            ],
            vec![edge("t", "success", "one"), edge("t", "success", "two")],
        ),
    ]);
    let single = engine.execute(request("single")).await?;
    let both = engine.execute(request("both")).await?;
    let ended = [&single, &both].map(|log| (log.workflow_status, said(log).last().copied()));
    assert_eq!(
        ended,
        [
            (
                WorkflowStatus::Error,
                // Named by its component, whatever the step is called.
                Some("The run failed: step one (Text to JSON) failed, and nothing is connected to its Error output. Its entry in Steps says why.")
            ),
            (
                WorkflowStatus::Error,
                Some("The run failed: steps one (Text to JSON), two (Text to JSON) failed, and nothing is connected to their Error outputs. Their entries in Steps say why.")
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn archived_and_turned_off_workflows_are_stopped_in_their_logs() -> TestResult {
    let mut archived = workflow("archived", vec![node("t", "manual", json!({}))], Vec::new());
    archived.is_archived = true;
    let mut off = workflow(
        "off",
        vec![
            node("t", "manual", json!({})),
            node("l", "log", json!({ "text": "ran" })),
        ],
        vec![edge("t", "success", "l")],
    );
    off.is_enabled = false;
    let (engine, store) = engine_with(vec![archived, off]);

    let waiting = |id: &str, workflow_id: &str, is_test_run: bool| {
        let mut log = log_record(id, workflow_id, WorkflowStatus::Waiting);
        log.logs = "Earlier line".to_string();
        let state = ResumeState {
            pending_stack: VecDeque::from(["l".to_string()]),
            executed_components: vec!["t".to_string()],
            ..ResumeState::default()
        };
        log.resume_data = serde_json::to_value(state).ok();
        log.resume_at = Some(Utc::now());
        log.is_test_run = is_test_run;
        log
    };
    store
        .save_log(log_record("queued", "archived", WorkflowStatus::Scheduled))
        .await?;
    store
        .save_log(waiting("sleeping", "archived", false))
        .await?;
    store.save_log(waiting("paused", "off", false)).await?;
    store.save_log(waiting("tested", "off", true)).await?;

    let mut stopped = Vec::new();
    for (log_id, workflow_id) in [
        ("queued", "archived"),
        ("sleeping", "archived"),
        ("paused", "off"),
    ] {
        let mut run = request(workflow_id);
        run.workflow_log_id = Some(log_id.to_string());
        let log = engine.execute(run).await?;
        assert!(log.completed_at.is_some() && log.resume_data.is_none() && log.resume_at.is_none());
        assert_eq!(
            store.get_log(log_id).await?.map(|kept| kept.logs),
            Some(log.logs.clone())
        );
        stopped.push((
            log.workflow_status,
            said(&log).join("\n"),
            why_it_stopped(&log).map(ToString::to_string),
        ));
    }
    let error = |logs: String| {
        let why = logs.lines().last().map(ToString::to_string);
        (WorkflowStatus::Error, logs, why)
    };
    assert_eq!(
        stopped,
        [
            error(WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE.to_string()),
            error(format!(
                "Earlier line\n{WORKFLOW_ARCHIVED_WHILE_WAITING_MESSAGE}"
            )),
            error(format!(
                "Earlier line\n{WORKFLOW_DISABLED_WHILE_WAITING_MESSAGE}"
            )),
        ]
    );

    // A person's test run of a workflow that is turned off carries on.
    let mut tested = request("off");
    tested.workflow_log_id = Some("tested".to_string());
    let log = engine.execute(tested).await?;
    assert_eq!(
        (log.workflow_status, steps(&log)),
        (WorkflowStatus::Success, vec!["l"])
    );

    // Without a log there is nothing to write the reason in.
    let refusals = [
        engine.execute(request("archived")).await,
        engine.execute(request("off")).await,
        engine.execute(request("nowhere")).await,
    ]
    .map(|result| {
        result
            .map(|log| log.workflow_status)
            .map_err(|err| err.to_string())
    });
    assert_eq!(
        refusals,
        [
            Err(WORKFLOW_ARCHIVED_BEFORE_RUN_MESSAGE.to_string()),
            Err(WORKFLOW_TURNED_OFF_MESSAGE.to_string()),
            Err("Workflow not found".to_string()),
        ]
    );
    let mut test_run = request("off");
    test_run.is_test_run = true;
    let log = engine.execute(test_run).await?;
    assert_eq!(
        (log.workflow_status, steps(&log)),
        (WorkflowStatus::Success, vec!["t", "l"])
    );
    Ok(())
}

/// Turning a workflow off stops what is not queued yet: a run that was let in before runs, as
/// Node's runner ran it.
#[tokio::test]
async fn a_run_queued_before_its_workflow_was_turned_off_still_runs() -> TestResult {
    let mut wf = workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("l", "log", json!({ "value": "ran" })),
        ],
        vec![edge("t", "success", "l")],
    );
    let (engine, store) = engine_with(vec![wf.clone()]);
    let queue = InMemoryWorkflowQueue::default();
    enqueue_workflow_run(store.as_ref(), &queue, request("wf"), None).await?;
    wf.is_enabled = false;
    store.upsert_workflow(wf);
    let refused = enqueue_workflow_run(store.as_ref(), &queue, request("wf"), None).await;
    let refused = refused.map_err(|err| err.to_string());
    assert_eq!(refused, Err(WORKFLOW_TURNED_OFF_MESSAGE.to_string()));

    let job = queue.pop_front().ok_or("the run let in while it was on")?;
    assert!(queue.queued_jobs().is_empty());
    let executor = WorkflowJobExecutor::new(Arc::new(engine));
    executor
        .run(WorkerJobContext::new(
            WORKFLOW_RUN_JOB_NAME,
            QueueName::Workflow,
            PgWorkflowQueue::build_enqueue_job(&job).payload,
            JobDeadline::with_timeout(Duration::from_secs(60)),
        ))
        .await?;
    let runs = store.list_logs_for_workflow("wf", 10).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (runs[0].workflow_status, steps(&runs[0])),
        (WorkflowStatus::Success, vec!["t", "l"])
    );
    Ok(())
}

/// OneUptime Cloud, where the project has no card on file.
#[derive(Debug)]
struct NoCardOnFile;

#[async_trait]
impl TrialFeatureGate for NoCardOnFile {
    fn holds_back(&self) -> bool {
        true
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
}

#[tokio::test]
async fn a_trial_without_a_card_does_not_run_a_workflow_that_calls_out() -> TestResult {
    let calls_out = workflow(
        "calls-out",
        vec![
            node("t", "manual", json!({})),
            node("j", "javascript", json!({ "code": "return {};" })),
        ],
        vec![edge("t", "success", "j")],
    );
    let logs_only = workflow(
        "logs-only",
        vec![
            node("t", "manual", json!({})),
            node("l", "log", json!({ "text": "ran" })),
        ],
        vec![edge("t", "success", "l")],
    );
    let (engine, store) = engine_with(vec![calls_out, logs_only]);
    let engine = engine.with_trial_gate(Arc::new(NoCardOnFile));
    let held_back = TrialHeldBackFeature::Workflows.held_back_message();

    // A queued run stops before its first step, and its log says what would let it run.
    store
        .save_log(log_record("queued", "calls-out", WorkflowStatus::Scheduled))
        .await?;
    let mut run = request("calls-out");
    run.workflow_log_id = Some("queued".to_string());
    let log = engine.execute(run).await?;
    assert_eq!(
        (log.workflow_status, said(&log), steps(&log)),
        (WorkflowStatus::Error, vec![held_back.as_str()], Vec::new())
    );
    assert!(log.completed_at.is_some());

    // Without a log, the run is refused in the same words.
    let refused = engine
        .execute(request("calls-out"))
        .await
        .map(|log| log.workflow_status)
        .map_err(|err| err.to_string());
    assert_eq!(refused, Err(held_back));

    // A workflow whose steps neither run code nor call out runs.
    let log = engine.execute(request("logs-only")).await?;
    assert_eq!(
        (log.workflow_status, steps(&log)),
        (WorkflowStatus::Success, vec!["t", "l"])
    );
    Ok(())
}

#[tokio::test]
async fn a_step_two_branches_lead_to_runs_once() -> TestResult {
    // Node queues a step only if it is not waiting in the queue already, so
    // when both branches lead to "c", it runs once.
    let log_step = |id: &str| node(id, "log", json!({ "text": id }));
    let (engine, _) = engine_with(vec![
        workflow(
            "diamond",
            vec![
                node("t", "manual", json!({})),
                log_step("a"),
                log_step("b"),
                log_step("c"),
            ],
            vec![
                edge("t", "success", "a"),
                edge("t", "success", "b"),
                edge("a", "out", "c"),
                edge("b", "out", "c"),
            ],
        ),
        workflow(
            "diamond-with-sleep",
            vec![
                node("t", "manual", json!({})),
                log_step("a"),
                node("s", "sleep", json!({ "seconds": 1 })),
                log_step("c"),
            ],
            vec![
                edge("t", "success", "a"),
                edge("t", "success", "s"),
                edge("a", "out", "c"),
                edge("s", "out", "c"),
            ],
        ),
    ]);
    let log = engine.execute(request("diamond")).await?;
    assert_eq!(
        (log.workflow_status, steps(&log)),
        (WorkflowStatus::Success, vec!["t", "a", "b", "c"])
    );

    // The same when the second branch sleeps first.
    let waiting = engine.execute(request("diamond-with-sleep")).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    let mut resume = request("diamond-with-sleep");
    resume.workflow_log_id = Some(waiting.id.clone());
    let log = engine.execute(resume).await?;
    assert_eq!(
        (log.workflow_status, steps(&log)),
        (WorkflowStatus::Success, vec!["t", "a", "s", "c"])
    );
    Ok(())
}

#[tokio::test]
async fn workflow_jobs_go_onto_the_postgres_queue_once_and_never_retry() -> TestResult {
    let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
    let jobs = ou_jobs::PgJobQueue::new(db.connect().await?);
    let queue = PgWorkflowQueue::new(jobs.clone());
    let mut run = request("queued");
    run.data = json!({ "from": "webhook" }).into();
    let job = QueuedWorkflowJob {
        request: run,
        delay_ms: 0,
        idempotency_key: Some("run-1".to_string()),
        is_resume: false,
    };

    // Without the queue's table the job cannot be written, and says so.
    let refused = queue
        .enqueue(job.clone())
        .await
        .map_err(|err| err.to_string());
    let reason = refused.err().unwrap_or_default();
    assert!(
        reason.starts_with("Failed to enqueue workflow job: "),
        "{reason}"
    );

    jobs.ensure_schema().await?;
    queue.enqueue(job.clone()).await?;
    // The same key again while the first waits: still one job.
    queue.enqueue(job.clone()).await?;
    let lease = Duration::from_secs(30);
    let claimed = jobs
        .claim_next(WORKFLOW_QUEUE_NAME, "worker", lease)
        .await?
        .ok_or("expected queued workflow job")?;
    assert_eq!(claimed.max_attempts, 1);
    assert_eq!(claimed.payload["jobName"], "Workflow:Run");
    assert_eq!(claimed.payload["isScheduledRun"], false);
    let mut data = serde_json::to_value(&job.request)?;
    data["isResume"] = json!(false);
    assert_eq!(claimed.payload["data"], data);
    let next = jobs
        .claim_next(WORKFLOW_QUEUE_NAME, "worker", lease)
        .await?;
    assert!(next.is_none());
    Ok(())
}

#[tokio::test]
async fn stuck_runs_end_as_node_ends_them() -> TestResult {
    let now = Utc::now();
    let minutes_ago = |minutes: i64| now - chrono::Duration::minutes(minutes);
    let stuck = |id: &str, status: WorkflowStatus, minutes: i64| {
        let mut log = log_record(id, "wf", status);
        log.logs = "Earlier line".to_string();
        log.created_at = minutes_ago(minutes);
        log.updated_at = minutes_ago(minutes);
        if status == WorkflowStatus::Waiting {
            log.resume_data = Some(json!({ "pendingStack": ["next"] }));
            log.resume_at = Some(minutes_ago(minutes));
        }
        log
    };
    let store = InMemoryWorkflowStore::default();
    for log in [
        stuck("scheduled-6", WorkflowStatus::Scheduled, 6),
        stuck("scheduled-2", WorkflowStatus::Scheduled, 2),
        // Node gives a run 10 minutes past its resume time.
        stuck("waiting-11", WorkflowStatus::Waiting, 11),
        stuck("waiting-12", WorkflowStatus::Waiting, 12),
        stuck("waiting-6", WorkflowStatus::Waiting, 6),
        stuck("running-15", WorkflowStatus::Running, 15),
        stuck("running-1", WorkflowStatus::Running, 1),
        stuck("done", WorkflowStatus::Success, 60),
    ] {
        store.save_log(log).await?;
    }
    let sweeper = TimeoutJobsSweeper {
        batch_size: 1,
        ..TimeoutJobsSweeper::default()
    };
    let report = sweeper.run_once(&store, now).await?;
    assert_eq!(
        (
            report.scheduled_timed_out,
            report.waiting_timed_out,
            report.running_timed_out
        ),
        (1, 2, 1)
    );
    let mut ended = Vec::new();
    for id in ["scheduled-6", "waiting-11", "running-15"] {
        let log = store.get_log(id).await?.ok_or("log missing")?;
        let last_line = said(&log).last().map(ToString::to_string);
        assert_ne!(last_line.as_deref(), log.logs.lines().last(), "no time");
        ended.push((
            log.workflow_status,
            last_line,
            log.completed_at,
            log.resume_at.is_some(),
        ));
    }
    let line = |text: &str| Some(text.to_string());
    assert_eq!(
        ended,
        [
            // A run that never started gets no completion time.
            (
                WorkflowStatus::Error,
                line("Workflow was not picked up by the runner and has timed out."),
                None,
                false
            ),
            (
                WorkflowStatus::Error,
                line("Workflow was waiting to resume but the resume job was not picked up in time. Marking as failed."),
                Some(now),
                false
            ),
            (
                WorkflowStatus::Error,
                line("Workflow execution timed out because the worker stopped before completing it."),
                Some(now),
                false
            ),
        ]
    );
    let mut untouched = Vec::new();
    for id in ["scheduled-2", "waiting-6", "running-1", "done"] {
        untouched.push(store.get_log(id).await?.map(|log| log.workflow_status));
    }
    assert_eq!(
        untouched,
        [
            Some(WorkflowStatus::Scheduled),
            Some(WorkflowStatus::Waiting),
            Some(WorkflowStatus::Running),
            Some(WorkflowStatus::Success),
        ]
    );

    // A run that moved on, or is gone, is left alone.
    let missed = [
        store
            .mark_timed_out_atomic("done", WorkflowStatus::Running, "x", true, now)
            .await?,
        store
            .mark_timed_out_atomic("gone", WorkflowStatus::Running, "x", true, now)
            .await?,
    ];
    assert_eq!(missed, [false, false]);
    Ok(())
}

#[tokio::test]
async fn a_stale_resume_job_leaves_the_run_alone_as_node_does() -> TestResult {
    let steps_of = |id: &str| {
        workflow(
            id,
            vec![
                node("t", "manual", json!({})),
                node("l", "log", json!({ "text": "ran" })),
            ],
            vec![edge("t", "success", "l")],
        )
    };
    let mut archived = steps_of("archived");
    archived.is_archived = true;
    let (engine, store) = engine_with(vec![steps_of("wf"), archived]);
    let ended = |id: &str, workflow_id: &str, status: WorkflowStatus| {
        let mut log = log_record(id, workflow_id, status);
        log.logs = "Earlier line".to_string();
        log
    };
    let runs = [
        ended("finished", "wf", WorkflowStatus::Success),
        ended("failed", "wf", WorkflowStatus::Error),
        ended("timed-out", "wf", WorkflowStatus::Timeout),
        ended("running", "wf", WorkflowStatus::Running),
        ended("archived-finished", "archived", WorkflowStatus::Success),
    ];
    for run in &runs {
        store.save_log(run.clone()).await?;
    }
    // Each resume job finds its run already gone on, and leaves it be.
    for run in &runs {
        let mut resume = request(&run.workflow_id);
        resume.workflow_log_id = Some(run.id.clone());
        let log = engine.execute(resume).await?;
        let kept = store.get_log(&run.id).await?.ok_or("log missing")?;
        assert_eq!(
            [
                (log.workflow_status, log.logs, log.step_trace.len()),
                (kept.workflow_status, kept.logs, kept.step_trace.len()),
            ],
            [
                (run.workflow_status, run.logs.clone(), 0),
                (run.workflow_status, run.logs.clone(), 0),
            ],
            "{}",
            run.id
        );
    }

    // A run still waiting whose state is gone cannot go on: it fails, saying so.
    store
        .save_log(ended("lost", "wf", WorkflowStatus::Waiting))
        .await?;
    let mut resume = request("wf");
    resume.workflow_log_id = Some("lost".to_string());
    let log = engine.execute(resume).await?;
    assert_eq!(
        (log.workflow_status, said(&log), log.step_trace.len()),
        (
            WorkflowStatus::Error,
            vec!["Earlier line", RESUME_STATE_NOT_FOUND_MESSAGE],
            0
        )
    );
    assert!(log.completed_at.is_some());
    assert_eq!(
        store.get_log("lost").await?.map(|kept| kept.logs),
        Some(log.logs)
    );
    Ok(())
}

/// An approval decided just as its time runs out wakes its run twice. One job carries the run on
/// and the other leaves it alone: the steps after the approval run once, and what the run logged
/// before it waited is kept, and said once.
#[tokio::test]
async fn a_run_that_two_jobs_wake_at_once_goes_on_once() -> TestResult {
    for run_as in [WorkflowRunAs::Default, WorkflowRunAs::ProjectOwner] {
        let store = Arc::new(TestStore::default());
        let mut deploy = workflow(
            "wf",
            vec![
                node("t", "manual", json!({})),
                node("before", "log", json!({ "value": "asking first" })),
                node(
                    "ask",
                    "request-approval",
                    json!({ "title": "Deploy", "summary": "Roll out 1.5" }),
                ),
                node("mail", "send-email", json!({ "subject": "Deployed" })),
            ],
            vec![
                edge("t", "success", "before"),
                edge("before", "out", "ask"),
                edge("ask", "approved", "mail"),
            ],
        );
        deploy.run_as = run_as;
        store.inner.upsert_workflow(deploy);
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        let mut engine =
            WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
        let mail = Arc::new(RecordingIntegrationBackend::default());
        engine.integration_backend = Arc::clone(&mail) as _;

        let asked = engine.execute(request("wf")).await?;
        assert_eq!(asked.workflow_status, WorkflowStatus::Waiting);
        engine
            .decide_approval(ApprovalDecision {
                project_id: "project",
                approval_id: &format!("{}:ask", asked.id),
                actor_user_id: "approver",
                approve: true,
                reason: None,
                plan_fingerprint: None,
            })
            .await?;
        let jobs = queue.queued_jobs();
        let [at_its_end, on_the_decision] = jobs.as_slice() else {
            return Err(format!("not two jobs: {jobs:?}").into());
        };

        // Both read the run while it still waits.
        let both = Arc::new(Barrier::new(2));
        store.read_together.lock().extend([Arc::clone(&both), both]);
        let (first, second) = tokio::join!(
            engine.execute(at_its_end.request.clone()),
            engine.execute(on_the_decision.request.clone()),
        );
        let sent = mail.recorded_calls();
        let sent: Vec<&str> = sent.iter().map(|(step, _, _)| step.as_str()).collect();
        assert_eq!(sent, ["send-email"]);

        let run = store.get_log(&asked.id).await?.ok_or("the run is gone")?;
        assert_eq!(run.workflow_status, WorkflowStatus::Success);
        assert_eq!(steps(&run), ["t", "before", "ask", "ask", "mail"]);
        assert!(run.logs.starts_with(&asked.logs), "{}", run.logs);
        let ran_first = said(&run)
            .into_iter()
            .filter(|line| *line == "Component Logs: before");
        assert_eq!(ran_first.count(), 1);
        assert_eq!(wrote(&run, "before"), ["Value: ", "asking first"]);
        // Whichever came second hands back the run as it found it, with all it had logged.
        for woken in [first?, second?] {
            assert!(woken.logs.starts_with(&asked.logs), "{}", woken.logs);
            assert!(steps(&woken).starts_with(&steps(&asked)));
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_run_with_no_step_to_start_from_fails_as_node_does() -> TestResult {
    let log_step = || node("l", "log", json!({ "value": "ran" }));
    let (engine, _) = engine_with(vec![
        workflow("no-trigger", vec![log_step()], Vec::new()),
        workflow("empty", Vec::new(), Vec::new()),
        workflow(
            "wf",
            vec![node("t", "manual", json!({})), log_step()],
            vec![edge("t", "success", "l")],
        ),
    ]);
    let mut ended = Vec::new();
    for (workflow_id, only) in [
        ("no-trigger", None),
        ("empty", None),
        ("wf", Some("ghost")),
        // A test of one step needs no trigger.
        ("no-trigger", Some("l")),
    ] {
        let mut run = request(workflow_id);
        run.run_only_component_id = only.map(str::to_string);
        let log = engine.execute(run).await?;
        let ran: Vec<String> = steps(&log).into_iter().map(str::to_string).collect();
        let lines = if ran.is_empty() {
            said(&log)
        } else {
            wrote(&log, "l")
        };
        ended.push((log.workflow_status, lines.join("\n"), ran));
    }
    let failed = |text: &str| (WorkflowStatus::Error, text.to_string(), Vec::new());
    assert_eq!(
        ended,
        [
            failed(NO_STEPS_TO_RUN_MESSAGE),
            failed(NO_STEPS_TO_RUN_MESSAGE),
            failed("Cannot run step ghost: there is no step with that id in this workflow."),
            (
                WorkflowStatus::Success,
                "Value: \nran".to_string(),
                vec!["l".to_string()]
            ),
        ]
    );
    Ok(())
}

pub(crate) fn text_variable(
    name: &str,
    workflow_id: Option<&str>,
    content: &str,
) -> WorkflowVariable {
    WorkflowVariable {
        id: name.to_string(),
        project_id: "project".to_string(),
        workflow_id: workflow_id.map(str::to_string),
        name: name.to_string(),
        content: content.to_string(),
        is_secret: false,
        variable_type: Default::default(),
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    }
}

#[tokio::test]
async fn a_triggers_values_are_never_read_as_templates() -> TestResult {
    let mut trigger = node(
        "t",
        "schedule",
        json!({ "schedule": "configured {{local.variables.token}}" }),
    );
    trigger.is_trigger = true;
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            trigger,
            node(
                "l",
                "log",
                json!({ "value": "{{local.components.t.returnValues.schedule}}" }),
            ),
        ],
        vec![edge("t", "execute", "l")],
    )]);
    store.upsert_variable(text_variable("token", Some("wf"), "abc"));
    let mut logged = Vec::new();
    for data in [
        json!({ "schedule": "{{local.variables.token}}" }),
        json!("text"),
    ] {
        let mut run = request("wf");
        run.data = data.into();
        let log = engine.execute(run).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success);
        logged.push(wrote(&log, "l").join("\n"));
    }
    assert_eq!(
        logged,
        [
            // What came in is passed on as it came, over the trigger's own value.
            "Value: \n{{local.variables.token}}",
            // Values that are not an object add nothing.
            "Value: \nconfigured abc",
        ]
    );
    Ok(())
}

/// The step after a page reads whom it paged, by the ID each of them has.
#[tokio::test]
async fn the_step_after_a_page_reads_whom_it_paged() -> TestResult {
    let jane = "10000000-0000-4000-8000-000000000001";
    let incident = "bbbbbbbb-0000-4000-8000-000000000001";
    let settings = json!({ "users": [jane], "about": "incident", "incident-id": incident });
    let paged = "{{local.components.p.returnValues.paged-users[0].id}}";
    let (mut engine, _) = engine_with(vec![workflow(
        "page",
        vec![
            node("t", "manual", json!({})),
            node("p", "page-users", settings),
            node("l", "log", json!({ "value": paged })),
        ],
        vec![edge("t", "success", "p"), edge("p", "success", "l")],
    )]);
    let backend = LiveIntegrationBackend::new();
    engine.integration_backend =
        Arc::new(backend.with_on_call_page_backend(Arc::new(Pager::default())));
    let log = engine.execute(request("page")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    assert_eq!(wrote(&log, "l"), ["Value: ", jane]);
    Ok(())
}

/// A step is told what its settings hold as they are saved, beside what they came to: a page
/// about a title that came to nothing wakes nobody with `{{...}}` for one, and goes on down its
/// Error output, where a step that was never set up stops the run.
#[tokio::test]
async fn a_page_step_tells_a_setting_that_came_to_nothing_from_one_never_set() -> TestResult {
    let jane = "10000000-0000-4000-8000-000000000001";
    let title = "{{local.components.t.returnValues.title}}";
    let page = |id: &str, settings: Value| {
        workflow(
            id,
            vec![
                node("t", "manual", json!({})),
                node("p", "page-users", settings),
                node("l", "log", json!({ "value": "page somebody else" })),
            ],
            vec![edge("t", "success", "p"), edge("p", "error", "l")],
        )
    };
    let (mut engine, _) = engine_with(vec![
        page("no-title", json!({ "users": [jane], "title": title })),
        page("no-users", json!({ "users": [], "title": title })),
    ]);
    engine.integration_backend = Arc::new(LiveIntegrationBackend::new());
    for (id, status, took, why) in [
        // It left by its Error output: that is why, and nothing stopped the run.
        (
            "no-title",
            WorkflowStatus::Success,
            vec!["t", "p", "l"],
            "Nobody was paged. Title came out empty when the step ran, and a page about a new alert needs a title.",
        ),
        (
            "no-users",
            WorkflowStatus::Error,
            vec!["t", "p"],
            "Users is empty, so this step has nobody to page. Open the step and choose who to page.",
        ),
    ] {
        let log = engine.execute(request(id)).await?;
        assert_eq!((log.workflow_status, steps(&log)), (status, took), "{id}");
        let page = &log.step_trace[1];
        let (left_by_error, stopped_the_run) = (&page.executed_port_reason, &page.error_message);
        let said_why = match status {
            WorkflowStatus::Success => [Some(why), None],
            _ => [None, Some(why)],
        };
        assert_eq!(
            [left_by_error.as_deref(), stopped_the_run.as_deref()],
            said_why
        );
        assert_eq!((page.status.as_str(), why_it_stopped(&log)), ("Error", None));
        assert_eq!(wrote(&log, "p"), [why], "{}", log.logs);
    }
    Ok(())
}

#[tokio::test]
async fn pinned_step_outputs_are_read_as_node_reads_them() -> TestResult {
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "l",
                "log",
                json!({
                    "value": "{{local.components.up.returnValues.name}}|{{local.components.list.returnValues}}"
                }),
            ),
        ],
        vec![edge("t", "success", "l")],
    )]);
    let mut logged = Vec::new();
    for only in [Some("l"), None] {
        let mut run = request("wf");
        run.run_only_component_id = only.map(str::to_string);
        // Only an object is taken as a step's outputs.
        run.pinned_step_outputs = BTreeMap::from([
            ("up".to_string(), json!({ "name": "Ada" }).into()),
            ("list".to_string(), json!(["x"]).into()),
        ]);
        let log = engine.execute(run).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success);
        assert_eq!(log.step_trace.single_step_component_id.as_deref(), only);
        let lines = said(&log);
        let warned = lines.iter().find(|line| line.starts_with("Warning: "));
        logged.push([
            lines[0].to_string(),
            warned.map(ToString::to_string).unwrap_or_default(),
            wrote(&log, "l").join("\n"),
        ]);
    }
    // A run of the whole workflow reads them too; the list is not there to read, which the
    // run says before the step runs (`logUnresolvedReferences`).
    let expected = [
        "Using pinned upstream outputs for steps: up.",
        "Warning: {{local.components.list.returnValues}} in \"Value\" did not resolve to anything and was left as literal text. Check the step id and the return value name.",
        "Value: \nAda|{{local.components.list.returnValues}}",
    ];
    assert_eq!(logged, [expected, expected]);
    Ok(())
}

#[tokio::test]
async fn a_test_of_one_failing_step_fails_the_run_as_node_does() -> TestResult {
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("j", "text-to-json", json!({ "text": "{not json" })),
            node("l", "log", json!({ "value": "handled" })),
        ],
        vec![edge("t", "success", "j"), edge("j", "error", "l")],
    )]);
    // The whole workflow handles the failure on the step's Error output.
    let whole = engine.execute(request("wf")).await?;
    // Tested alone, the step has nothing after it, so nothing handles it.
    let mut one = request("wf");
    one.run_only_component_id = Some("j".to_string());
    let alone = engine.execute(one).await?;
    assert_eq!(
        [&whole, &alone].map(|log| (log.workflow_status, steps(log), said(log).last().copied())),
        [
            (
                WorkflowStatus::Success,
                vec!["t", "j", "l"],
                Some("Executing Port: Out")
            ),
            (
                WorkflowStatus::Error,
                vec!["j"],
                Some("The run failed: step j (Text to JSON) failed, and nothing is connected to its Error output. Its entry in Steps says why.")
            ),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_sleep_with_nothing_after_it_does_not_suspend_the_run() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(workflow(
        "last",
        vec![
            node("t", "manual", json!({})),
            node("s", "sleep", json!({ "seconds": 5 })),
        ],
        vec![edge("t", "success", "s")],
    ));
    store.upsert_workflow(workflow(
        "middle",
        vec![
            node("t", "manual", json!({})),
            node("s", "sleep", json!({ "seconds": 5 })),
            node("l", "log", json!({ "value": "after" })),
        ],
        vec![edge("t", "success", "s"), edge("s", "out", "l")],
    ));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);

    let last = engine.execute(request("last")).await?;
    // Tested alone, the step has nothing after it either.
    let mut one = request("middle");
    one.run_only_component_id = Some("s".to_string());
    let alone = engine.execute(one).await?;
    for log in [&last, &alone] {
        assert_eq!(log.workflow_status, WorkflowStatus::Success);
        assert!(log.completed_at.is_some() && log.resume_data.is_none() && log.resume_at.is_none());
    }
    assert_eq!((steps(&last), steps(&alone)), (vec!["t", "s"], vec!["s"]));
    assert!(queue.queued_jobs().is_empty());

    // With a step after it, the run sleeps until it is due.
    let middle = engine.execute(request("middle")).await?;
    assert_eq!(
        (
            middle.workflow_status,
            steps(&middle),
            queue.queued_jobs().len()
        ),
        (WorkflowStatus::Waiting, vec!["t", "s"], 1)
    );
    Ok(())
}

/// Each built-in component's title, as Node's component metadata has it.
const NODE_TITLES: [(&str, &str); 44] = [
    ("webhook", "Webhook"),
    ("incoming-email", "Incoming Email"),
    ("huntress-incident-report", "Huntress Incident Report"),
    ("schedule", "Schedule"),
    ("manual", "Manual"),
    ("if-else", "If / Else"),
    ("switch", "Switch / Case"),
    ("for-each", "For Each (Loop)"),
    ("sleep", "Sleep"),
    ("request-approval", "Request Approval"),
    ("workflow-run", "Execute Workflow"),
    ("runbook-run", "Run Runbook"),
    ("log", "Log"),
    ("api-get", "API Get (JSON)"),
    ("api-get-by-id", "API Get By ID (JSON)"),
    ("api-post", "API Post (JSON)"),
    ("api-put", "API Put (JSON)"),
    ("api-patch", "API Patch (JSON)"),
    ("api-delete", "API Delete (JSON)"),
    ("javascript", "Run Custom JavaScript"),
    ("javascript-check", "Check With JavaScript"),
    ("send-email", "Send Email"),
    ("slack-send-message-to-channel", "Send Message to Slack"),
    ("discord-send-message-to-channel", "Send Message to Discord"),
    (
        "microsoft-teams-send-message-to-channel",
        "Send Message to Teams",
    ),
    ("telegram-send-message-to-chat", "Send Message to Telegram"),
    ("irc-send-message-to-channel", "Send Message to IRC"),
    (
        "mattermost-send-message-to-channel",
        "Send Message to Mattermost",
    ),
    ("page-users", "Page Users"),
    ("page-team", "Page a Team"),
    ("page-on-call", "Page Whoever Is On Call"),
    ("page-on-call-policy", "Page an On-Call Policy"),
    ("json-to-text", "JSON to Text"),
    ("text-to-json", "Text to JSON"),
    ("merge-json", "Merge JSON"),
    ("transform-data", "Transform Data"),
    ("ai-generate-text", "Generate Text with AI"),
    ("verify-production-health", "Verify Production Health"),
    ("get-files-from-markdown", "Get Files From Markdown"),
    ("get-attachments-from-record", "Get Attachments From Record"),
    ("incident-from-another-tool", "Incident From Another Tool"),
    ("alert-from-another-tool", "Alert From Another Tool"),
    ("openstack-propose-fix", "Propose an OpenStack fix"),
    ("zabbix-update-problem", "Update Zabbix Problem"),
];

#[test]
fn components_carry_nodes_titles() {
    let registry = ComponentRegistry::default();
    let titles: Vec<(&str, &str)> = NODE_TITLES
        .iter()
        .map(|(id, _)| {
            let title = registry.get(id).map_or("", |desc| desc.title.as_str());
            (*id, title)
        })
        .collect();
    assert_eq!(titles, NODE_TITLES);
    // The registry holds them and a step for each record table, once each.
    let ids: std::collections::BTreeSet<&str> =
        registry.all().map(|desc| desc.id.as_str()).collect();
    assert_eq!(ids.len(), registry.len());
    assert!(NODE_TITLES.iter().all(|(id, _)| ids.contains(id)));
    assert!(ids.contains("incident-create-one") && registry.len() > NODE_TITLES.len());
}

#[tokio::test]
async fn a_dry_run_skips_side_effects_as_node_does() -> TestResult {
    let (engine, _) = engine_with(vec![workflow(
        "dry",
        vec![
            node("t", "manual", json!({})),
            node(
                "post",
                "api-post",
                json!({ "url": "https://example.com/hook", "request-headers": "{\"Authorization\": \"Bearer x\"}" }),
            ),
            node(
                "said",
                "log",
                json!({ "value": "{{local.components.post.returnValues.simulatedMessage}}" }),
            ),
            node(
                "check",
                "javascript-check",
                json!({ "code": "return false;" }),
            ),
            node("checked", "log", json!({ "value": "yes" })),
            node(
                "md",
                "get-files-from-markdown",
                json!({ "markdown": "[a](https://example.com/a.txt)" }),
            ),
        ],
        vec![
            edge("t", "success", "post"),
            edge("post", "success", "said"),
            edge("t", "success", "check"),
            edge("check", "yes", "checked"),
            edge("t", "success", "md"),
        ],
    )]);
    let mut run = request("dry");
    run.is_dry_run = true;
    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success);
    // Steps that change nothing run; the rest are said and skipped, going on
    // by their Success or Out port, else their first port that is not Error.
    assert_eq!(steps(&log), ["t", "post", "check", "md", "said", "checked"]);
    assert_eq!(said(&log)[0], DRY_RUN_STARTED_LINE);
    let written = ["post", "check", "md", "said", "checked"].map(|id| wrote(&log, id).join("\n"));
    assert_eq!(
        written,
        [
            "[Dry run] Would execute API Post (JSON) (post) — skipped external side effect in dry-run mode.",
            "[Dry run] Would execute Check With JavaScript (check) — skipped external side effect in dry-run mode.",
            "[Dry run] Would execute Get Files From Markdown (md) — skipped external side effect in dry-run mode.",
            "Value: \n[Dry run] Would execute API Post (JSON) (post)",
            "Value: \nyes",
        ]
    );
    let simulated = log
        .step_trace
        .iter()
        .filter(|step| step.is_dry_run_simulated);
    let simulated: Vec<&str> = simulated.map(|step| step.node_id.as_str()).collect();
    assert_eq!(simulated, ["post", "check", "md"]);
    let post = log
        .step_trace
        .iter()
        .find(|entry| entry.node_id == "post")
        .ok_or("no post step")?;
    assert_eq!(
        post.return_values,
        json!({
            "dryRun": true,
            "simulatedMessage": "[Dry run] Would execute API Post (JSON) (post)",
            "resolvedArguments": { "url": "https://example.com/hook", "request-headers": "[REDACTED]" },
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_run_resumes_from_what_its_state_holds() -> TestResult {
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("l", "log", json!({ "value": "after" })),
        ],
        vec![edge("t", "success", "l")],
    )]);
    let mut resumed = Vec::new();
    // State with only some of its parts, and state that is not state at all.
    for (id, state) in [
        ("partial", json!({ "pendingStack": ["l"] })),
        ("unreadable", json!("not a state")),
    ] {
        let mut waiting = log_record(id, "wf", WorkflowStatus::Waiting);
        waiting.resume_data = Some(state);
        store.save_log(waiting).await?;
        let mut resume = request("wf");
        resume.workflow_log_id = Some(id.to_string());
        let log = engine.execute(resume).await?;
        let ran: Vec<String> = steps(&log).into_iter().map(str::to_string).collect();
        resumed.push((log.workflow_status, ran));
    }
    // Neither starts the run again from its trigger, and one whose steps cannot be told is no
    // success.
    assert_eq!(
        resumed,
        [
            (WorkflowStatus::Success, vec!["l".to_string()]),
            (WorkflowStatus::Error, Vec::new()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_run_keeps_what_it_started_with_as_node_does() -> TestResult {
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![node("t", "manual", json!({}))],
        Vec::new(),
    )]);
    // JSON of exactly the most kept, and of one more: `{"v":"…"}` is 8 more.
    let at_most = "é".repeat(MAX_TRIGGER_VALUES_LENGTH - 8);
    let too_long = "é".repeat(MAX_TRIGGER_VALUES_LENGTH - 7);
    let mut kept = Vec::new();
    for (data, only) in [
        (json!({ "a": 1 }), None),
        (json!({ "v": at_most }), None),
        (json!({ "v": too_long }), None),
        // `returnValues || {}`
        (Value::Null, None),
        (json!(0), None),
        // A test of one step keeps nothing.
        (json!({ "a": 1 }), Some("t")),
    ] {
        let mut run = request("wf");
        run.data = data.into();
        run.run_only_component_id = only.map(str::to_string);
        let log = engine.execute(run).await?;
        kept.push(log.trigger_values.as_object().map(|values| values.len()));
    }
    assert_eq!(kept, [Some(1), Some(1), None, Some(0), Some(0), None]);
    Ok(())
}

#[tokio::test]
async fn a_run_says_when_it_suspends_as_node_does() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("s", "sleep", json!({ "seconds": 5 })),
            node("l", "log", json!({ "value": "after" })),
        ],
        vec![edge("t", "success", "s"), edge("s", "out", "l")],
    ));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    let sleeps = "Workflow will sleep for 5000ms and then continue to the next step.";
    let suspended = "Workflow suspended for 5000ms. It will resume automatically.";

    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Waiting);
    assert_eq!(wrote(&log, "s"), [sleeps]);
    assert_eq!(said(&log).last(), Some(&suspended));

    // A state too large to keep fails the run instead, saying why after it.
    engine.config.max_resume_data_bytes = 10;
    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    let lines = said(&log);
    let [.., before, refusal] = lines.as_slice() else {
        return Err(format!("too few lines: {lines:?}").into());
    };
    assert_eq!((wrote(&log, "s"), *before), (vec![sleeps], suspended));
    assert_eq!(why_it_stopped(&log), Some(*refusal));
    assert!(
        refusal.starts_with("Workflow resume state is too large to suspend (")
            && refusal.ends_with(" bytes exceeds limit of 10 bytes). Reduce large outputs stored before the Sleep step."),
        "{refusal}"
    );
    assert!(log.resume_data.is_none() && log.completed_at.is_some());
    // Only the first run waits to wake up.
    assert_eq!(queue.queued_jobs().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_run_stops_at_the_step_whose_values_it_has_no_room_for() -> TestResult {
    let text = "x".repeat(400 * 1024);
    let step = |id: &str| node(id, "transform-data", json!({ "input": text }));
    let (mut engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            step("a"),
            step("b"),
            step("c"),
            step("d"),
        ],
        vec![
            edge("t", "success", "a"),
            edge("a", "success", "b"),
            edge("b", "success", "c"),
            edge("c", "success", "d"),
        ],
    )]);
    let ran = |log: &WorkflowLogRecord| {
        let steps = log.step_trace.iter();
        let steps = steps.map(|step| (step.node_id.clone(), step.status.clone()));
        steps.collect::<Vec<_>>()
    };
    let step = |id: &str, status: &str| (id.to_string(), status.to_string());

    let log = engine.execute(request("wf")).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success);
    assert_eq!(
        ran(&log),
        ["t", "a", "b", "c", "d"].map(|id| step(id, "Success"))
    );

    engine.config.max_values_mb = 1;
    let log = engine.execute(request("wf")).await?;
    let too_much = "What the steps of this run returned and logged takes more than 1 MB of memory. Let them return less, such as fewer records at a time.";
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    let expected = [
        step("t", "Success"),
        step("a", "Success"),
        step("b", "Success"),
        step("c", "Error"),
    ];
    assert_eq!(ran(&log), expected);
    let said = log
        .step_trace
        .last()
        .and_then(|step| step.error_message.as_deref());
    assert!(said.is_some_and(|said| said.contains(too_much)), "{said:?}");
    assert!(log.logs.contains(too_much), "{}", log.logs);
    Ok(())
}

#[tokio::test]
async fn the_time_a_run_waits_for_memory_is_not_its_own() -> TestResult {
    let (mut engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("a", "log", json!({ "value": "done" })),
        ],
        vec![edge("t", "success", "a")],
    )]);
    // All that is shared is one place, which another run has longer than this one may take.
    let shared: &'static SharedMemory = Box::leak(Box::new(SharedMemory::of_megabytes(1, 0)));
    engine.config.shared_memory = shared;
    engine.config.workflow_timeout_ms = 3_000;
    let mut other = shared.share();
    other.hold(8 * 1024 * 1024, Duration::ZERO).await?;
    let gives_back = async {
        tokio::time::sleep(Duration::from_secs(4)).await;
        drop(other);
    };

    let (log, ()) = tokio::join!(engine.execute(request("wf")), gives_back);

    let log = log?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    let waited = " seconds for memory that other runs held.";
    assert!(log.logs.contains(waited), "{}", log.logs);
    Ok(())
}

#[tokio::test]
async fn a_step_does_not_run_when_its_settings_come_to_too_much() -> TestResult {
    let named = "{{local.components.t.returnValues.text}}";
    let log_step =
        |id: &str, times: usize| node(id, "log", json!({ "value": named.repeat(times) }));
    let (mut engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            log_step("a", 3),
            log_step("b", 4),
        ],
        vec![edge("t", "success", "a"), edge("a", "out", "b")],
    )]);
    engine.config.max_settings_mb = 1;
    let mut request = request("wf");
    request.data = json!({ "text": "x".repeat(300_000) }).into();

    let log = engine.execute(request).await?;
    let steps = log.step_trace.iter();
    let steps: Vec<_> = steps
        .map(|step| (step.node_id.as_str(), step.status.as_str()))
        .collect();
    assert_eq!(steps, [("t", "Success"), ("a", "Success"), ("b", "Error")]);
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    let why = "Setting \"Value\" cannot be filled in: with the values they name, the settings of this step come to more than 1 MB of text. Name less in them, such as one field in place of a whole record.";
    assert_eq!(log.step_trace[2].error_message.as_deref(), Some(why));
    assert_eq!(said(&log).last(), Some(&why));
    Ok(())
}

#[tokio::test]
async fn a_runs_log_and_resume_state_are_held_to_the_limits_the_settings_give() -> TestResult {
    let env = ou_config::EnvSource::from_pairs([
        ("WORKFLOW_MAX_LOG_CHARS", "1024"),
        ("WORKFLOW_MAX_RESUME_DATA_BYTES", "1024"),
    ]);
    let mut warnings = Vec::new();
    let config = ou_workflow::engine::WorkflowEngineConfig::from_env(&env, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        (config.max_log_chars, config.max_resume_data_bytes),
        (1024, 1024)
    );

    let long = "x".repeat(5_000);
    let (mut engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node("l", "log", json!({ "value": long })),
        ],
        vec![edge("t", "success", "l")],
    )]);
    let uncapped = engine.execute(request("wf")).await?;
    assert!(uncapped.logs.len() > 5_000, "512 KiB by default");
    engine.config = config;
    let capped = engine.execute(request("wf")).await?;
    assert!(capped.logs.len() <= 1024, "{}", capped.logs.len());
    assert!(capped.logs.contains("to fit workflow log size limit"));

    // Below 1024, or not a whole number: Node's defaults, with a warning.
    let small = ou_config::EnvSource::from_pairs([
        ("WORKFLOW_MAX_LOG_CHARS", "100"),
        ("WORKFLOW_MAX_RESUME_DATA_BYTES", "1MB"),
    ]);
    let config = ou_workflow::engine::WorkflowEngineConfig::from_env(&small, &mut warnings);
    assert_eq!(
        (config.max_log_chars, config.max_resume_data_bytes),
        (512 * 1024, 1024 * 1024)
    );
    assert_eq!(warnings.len(), 2);
    // Read from a lookup alike.
    let looked_up = ou_workflow::engine::WorkflowEngineConfig::from_lookup(|key| {
        (key == "WORKFLOW_MAX_RESUME_DATA_BYTES").then(|| "2048".to_string())
    });
    assert_eq!(looked_up.max_resume_data_bytes, 2048);
    Ok(())
}

#[tokio::test]
async fn the_in_memory_store_keeps_schedules_and_lists_runs_newest_first() -> TestResult {
    let store = InMemoryWorkflowStore::default();
    let mut scheduled = workflow("wf", Vec::new(), Vec::new());
    scheduled.trigger_id = Some("schedule".to_string());
    store.upsert_workflow(scheduled);
    let none = KeptSchedule::default();
    let every = |minutes: u32| KeptSchedule {
        schedule: Some(format!("*/{minutes} * * * *")),
        ..KeptSchedule::default()
    };
    store.keep_schedule("wf", &none, &every(5)).await?;
    // Whoever read it before that does not write over it.
    store.keep_schedule("wf", &none, &every(10)).await?;
    store.keep_schedule("gone", &none, &every(5)).await?;
    store.forget_ended_schedules().await?;
    assert_eq!(
        ["wf", "gone", "never"].map(|id| store.kept_schedule(id)),
        [every(5), none.clone(), none]
    );

    let now = Utc::now();
    for (id, workflow_id, minutes_ago) in [
        ("a", "wf", 3),
        ("b", "wf", 1),
        ("c", "wf", 2),
        ("x", "other", 0),
    ] {
        let mut log = log_record(id, workflow_id, WorkflowStatus::Success);
        log.created_at = now - chrono::Duration::minutes(minutes_ago);
        store.save_log(log).await?;
    }
    let listed = store.list_logs_for_workflow("wf", 2).await?;
    let ids: Vec<&str> = listed.iter().map(|log| log.id.as_str()).collect();
    assert_eq!(ids, ["b", "c"]);
    Ok(())
}

#[tokio::test]
async fn a_run_reads_global_variables_unless_its_run_as_withholds_them() -> TestResult {
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "l",
                "log",
                json!({ "value": "{{global.variables.region}}/{{local.variables.team}}" }),
            ),
        ],
        vec![edge("t", "success", "l")],
    )]);
    store.upsert_variable(text_variable("region", None, "eu"));
    store.upsert_variable(text_variable("team", Some("wf"), "ops"));
    let log = engine.execute(request("wf")).await?;
    assert_eq!(wrote(&log, "l"), ["Value: ", "eu/ops"]);
    Ok(())
}

#[tokio::test]
async fn a_resumed_run_still_reads_a_step_taken_out_while_it_slept() -> TestResult {
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "l",
                "log",
                json!({ "value": "{{local.components.gone.returnValues.a}}" }),
            ),
        ],
        vec![edge("t", "success", "l")],
    )]);
    let mut waiting = log_record("waiting", "wf", WorkflowStatus::Waiting);
    waiting.resume_data = serde_json::to_value(ResumeState {
        pending_stack: VecDeque::from(["l".to_string()]),
        executed_components: vec!["t".to_string(), "gone".to_string()],
        component_return_values: BTreeMap::from([
            ("t".to_string(), json!({}).into()),
            ("gone".to_string(), json!({ "a": 1 }).into()),
        ]),
        ..ResumeState::default()
    })
    .ok();
    store.save_log(waiting).await?;
    let mut resume = request("wf");
    resume.workflow_log_id = Some("waiting".to_string());
    let log = engine.execute(resume).await?;
    assert_eq!(
        (log.workflow_status, wrote(&log, "l")),
        (WorkflowStatus::Success, vec!["Value: ", "1"])
    );
    Ok(())
}

#[tokio::test]
async fn a_value_that_came_through_empty_is_said_in_the_log() -> TestResult {
    let nothing = "{{local.components.t.returnValues.nothing}}";
    let (engine, store) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "a",
                "request-approval",
                json!({ "title": "Deploy", "summary": format!("Deploy {nothing}, {nothing}") }),
            ),
            node("l", "log", json!({ "value": nothing })),
        ],
        vec![edge("t", "success", "a"), edge("a", "approved", "l")],
    )]);
    // The run starts with `nothing` holding no value.
    let mut run = request("wf");
    run.data = json!({ "nothing": null }).into();
    let waiting = engine.execute(run).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    let approval_id = format!("{}:a", waiting.id);
    engine
        .approval_store
        .record_decision(
            &ou_workflow::ApprovalDecision {
                project_id: "project",
                approval_id: &approval_id,
                actor_user_id: "approver-1",
                approve: true,
                reason: None,
                plan_fingerprint: None,
            },
            Utc::now(),
        )
        .await?;
    let mut resume = request("wf");
    resume.workflow_log_id = Some(waiting.id.clone());
    let done = engine.execute(resume).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    let kept = store.get_log(&waiting.id).await?.ok_or("log missing")?;
    // Each time the step runs. A record without that value is no mistake in the workflow, so
    // nothing warns about it.
    let empty = |setting: &str| {
        format!("{nothing} in \"{setting}\" has no value in this run, so it came through empty.")
    };
    let lines = said(&kept).into_iter();
    let lines: Vec<&str> = lines.filter(|line| line.starts_with(nothing)).collect();
    assert_eq!(lines, [empty("Summary"), empty("Summary"), empty("Value")]);
    let trace: Vec<(&str, &str, usize)> = kept
        .step_trace
        .iter()
        .map(|step| {
            (
                step.node_id.as_str(),
                step.status.as_str(),
                step.warnings.len(),
            )
        })
        .collect();
    assert_eq!(trace, ["t", "a", "a", "l"].map(|id| (id, "Success", 0)));
    Ok(())
}

/// Regression for A4-T6-01: `EmptyValueOptions` must ONLY be applied to non-table components
/// whose argument input type is in `SETTINGS_THAT_TAKE_EMPTY_VALUES` (`EmptyValues.ts`).
/// BaseModel steps (`table_name.is_some()`) and non-text settings (URL, JavaScript, Number)
/// must keep null-traversal references literal so BaseModel `delete-many`/`update-many` never
/// turn a missing relation ID into `{"monitorId": null}` and are caught by
/// `assert_ids_are_resolved`.
#[tokio::test]
async fn empty_value_options_are_restricted_to_non_table_text_arguments() -> TestResult {
    let model_store = Arc::new(ou_workflow::InMemoryBaseModelStore::default());
    // Seed an unrelated alert whose monitorId is null; it MUST NOT be deleted when a
    // delete-many query references a missing relation ID (`model.monitor._id` where
    // `model.monitor` is null, e.g. an alert raised by an SLO)!
    let mut alert_fields = Map::new();
    alert_fields.insert("title".to_string(), json!("Unrelated SLO Alert"));
    alert_fields.insert("monitorId".to_string(), Value::Null);
    model_store.seed_record("Alert", "project", "alert-slo-1", alert_fields, false);

    let (mut engine, store) = engine_with(vec![
        workflow(
            "wf-delete-null-id",
            vec![
                node("t", "manual", json!({})),
                node(
                    "del",
                    "alert-delete-many",
                    json!({
                        "query": "{\"monitorId\": \"{{local.components.t.returnValues.model.monitor._id}}\"}"
                    }),
                ),
            ],
            vec![edge("t", "success", "del")],
        ),
        workflow(
            "wf-non-text-args",
            vec![
                node("t", "manual", json!({})),
                node(
                    "js",
                    "javascript",
                    json!({
                        "code": "const x = \"{{local.components.t.returnValues.model.monitor.name}}\"; return x;",
                        "arguments": "{\"note\": \"{{local.components.t.returnValues.model.monitor.name}}\"}"
                    }),
                ),
                node(
                    "log1",
                    "log",
                    json!({ "value": "Msg: {{local.components.t.returnValues.model.monitor.name}}" }),
                ),
            ],
            vec![edge("t", "success", "js"), edge("js", "success", "log1")],
        ),
    ]);
    engine.model_store = Arc::clone(&model_store) as Arc<dyn ou_workflow::BaseModelStore>;

    // 1. BaseModel delete-many traversing null relation must NOT match {"monitorId": null}
    //    and MUST fail on error port via assert_ids_are_resolved.
    let mut req = request("wf-delete-null-id");
    req.data = json!({ "model": { "monitor": null } }).into();
    let log = engine.execute(req).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    let del_step = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "del")
        .ok_or("missing del step")?;
    assert_eq!(del_step.execute_port, "error");
    assert!(
        log.logs.contains("unresolved reference"),
        "expected assert_ids_are_resolved error in logs: {}",
        log.logs
    );
    // The seeded alert with monitorId: null must still exist untouched!
    let remaining = model_store
        .find_many(
            "Alert",
            &RunPrincipal {
                project_id: "project".to_string(),
                workflow_id: "wf-delete-null-id".to_string(),
                ..Default::default()
            },
            &Map::new(),
            None,
            10,
        )
        .await?;
    assert_eq!(remaining.len(), 1);

    // 2. Descriptor takes_empty_values matches Node's EmptyValues.ts table:
    assert!(!engine
        .registry
        .get("alert-delete-many")
        .ok_or("alert-delete-many")?
        .takes_empty_values("query"));
    assert!(!engine
        .registry
        .get("api-get")
        .ok_or("api-get")?
        .takes_empty_values("url"));
    assert!(engine
        .registry
        .get("api-post")
        .ok_or("api-post")?
        .takes_empty_values("request-body"));
    assert!(!engine
        .registry
        .get("javascript")
        .ok_or("javascript")?
        .takes_empty_values("code"));
    assert!(engine
        .registry
        .get("javascript")
        .ok_or("javascript")?
        .takes_empty_values("arguments"));
    assert!(!engine
        .registry
        .get("sleep")
        .ok_or("sleep")?
        .takes_empty_values("seconds"));
    assert!(engine
        .registry
        .get("slack-send-message-to-channel")
        .ok_or("slack")?
        .takes_empty_values("text"));
    assert!(!engine
        .registry
        .get("slack-send-message-to-channel")
        .ok_or("slack")?
        .takes_empty_values("webhook-url"));

    // 3. In wf-non-text-args, `javascript.code` keeps the unresolved `{{...}}` literal
    //    while `javascript.arguments` (JSON) and `log.value` (Any Type) resolve empty!
    let mut req2 = request("wf-non-text-args");
    req2.data = json!({ "model": { "monitor": null } }).into();
    let log2 = engine.execute(req2).await?;
    assert_eq!(log2.workflow_status, WorkflowStatus::Success);
    let kept2 = store.get_log(&log2.id).await?.ok_or("log2 missing")?;
    let js_step = kept2
        .step_trace
        .iter()
        .find(|s| s.node_id == "js")
        .ok_or("missing js step")?;
    assert_eq!(
        js_step.return_values["returnValue"],
        json!("{{local.components.t.returnValues.model.monitor.name}}")
    );
    assert_eq!(js_step.arguments["arguments"], json!({ "note": "" }));
    let log_step = kept2
        .step_trace
        .iter()
        .find(|s| s.node_id == "log1")
        .ok_or("missing log1 step")?;
    assert_eq!(log_step.arguments["value"], json!("Msg: "));
    Ok(())
}

/// `RunWorkflow.logUnresolvedReferences`'s warning about `references` in a Log step's Value.
fn did_not_resolve(references: &[&str]) -> WorkflowStepTraceWarning {
    WorkflowStepTraceWarning {
        message: format!(
            "{} in \"Value\" did not resolve to anything and was left as literal text. Check the step id and the return value name.",
            references.join(", ")
        ),
        argument_id: Some("value".to_string()),
        unresolved_references: references.iter().map(ToString::to_string).collect(),
    }
}

#[tokio::test]
async fn a_reference_that_resolves_to_nothing_is_said_out_loud_on_its_step() -> TestResult {
    let typo = "{{local.componets.t.returnValues.text}}";
    let unknown_step = "{{local.components.nope.returnValues.text}}";
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "l",
                "log",
                json!({
                    "value": format!(
                        "{typo} / {{{{local.components.t.returnValues.text}}}} / {typo} / {unknown_step}"
                    )
                }),
            ),
            node("after", "log", json!({ "value": "after" })),
        ],
        vec![edge("t", "success", "l"), edge("l", "out", "after")],
    )]);
    let mut run = request("wf");
    run.data = json!({ "text": "hello" }).into();
    let log = engine.execute(run).await?;

    // The run goes on, with the references left as written.
    assert_eq!(log.workflow_status, WorkflowStatus::Success);
    assert_eq!(steps(&log), ["t", "l", "after"]);
    let step = log
        .step_trace
        .iter()
        .find(|entry| entry.node_id == "l")
        .ok_or("no step l")?;
    assert_eq!(
        step.arguments["value"],
        json!(format!("{typo} / hello / {typo} / {unknown_step}"))
    );
    // Each one once, in the order written, on the step and in the log.
    let warning = did_not_resolve(&[typo, unknown_step]);
    assert_eq!(step.warnings, vec![warning.clone()]);
    assert!(
        log.logs.contains(&format!("Warning: {}", warning.message)),
        "{}",
        log.logs
    );
    // A step whose references all resolved is not warned about.
    let after = log.step_trace.last().ok_or("no last step")?;
    assert!(after.warnings.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_run_asked_to_fail_on_unresolved_references_stops_on_the_first() -> TestResult {
    let typo = "{{local.components.t.returnValues.txet}}";
    let (engine, _) = engine_with(vec![workflow(
        "wf",
        vec![
            node("t", "manual", json!({})),
            node(
                "ok",
                "log",
                json!({ "value": "{{local.components.t.returnValues.text}}" }),
            ),
            node("l", "log", json!({ "value": typo })),
            node("after", "log", json!({ "value": "after" })),
        ],
        vec![
            edge("t", "success", "ok"),
            edge("ok", "out", "l"),
            edge("l", "out", "after"),
        ],
    )]);
    let mut run = request("wf");
    run.data = json!({ "text": "hello" }).into();
    run.fail_on_unresolved_references = true;
    let log = engine.execute(run).await?;

    // The step fails before it runs, and the run with it: nothing after it runs.
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    assert_eq!(steps(&log), ["t", "ok", "l"]);
    let warning = did_not_resolve(&[typo]);
    let step = log.step_trace.last().ok_or("no trace")?;
    assert_eq!(
        (
            step.node_id.as_str(),
            step.status.as_str(),
            step.error_message.as_deref(),
            &step.warnings
        ),
        (
            "l",
            "Error",
            Some(warning.message.as_str()),
            &vec![warning.clone()]
        )
    );
    // The log says so: the warning, then why the run stopped; the step never logged.
    let warned = format!("Warning: {}", warning.message);
    assert!(said(&log).ends_with(&[&warned, &warning.message]));
    assert!(wrote(&log, "l").is_empty(), "{}", log.logs);
    Ok(())
}

#[tokio::test]
async fn the_sweeper_leaves_a_run_that_moved_on_before_it_came() -> TestResult {
    let store = TestStore {
        gone_stuck_run: Some("gone".to_string()),
        ..TestStore::default()
    };
    let now = Utc::now();
    let mut stuck = log_record("stuck", "wf", WorkflowStatus::Running);
    stuck.updated_at = now - chrono::Duration::minutes(30);
    store.save_log(stuck).await?;
    // One page holds both, so the sweep reads no second page.
    let report = TimeoutJobsSweeper::default().run_once(&store, now).await?;
    assert_eq!(report.running_timed_out, 1);
    assert_eq!(
        store.get_log("stuck").await?.map(|log| log.workflow_status),
        Some(WorkflowStatus::Error)
    );
    assert_eq!(store.get_log("gone").await?.map(|log| log.id), None);
    Ok(())
}

/// A database whose every read runs out of time.
#[derive(Debug)]
struct TimedOutDatabase;

#[async_trait]
impl BaseModelStore for TimedOutDatabase {
    async fn is_private_record(&self, _: &str, _: &str) -> bool {
        false
    }
    async fn create_one(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        Ok(json!({}))
    }
    async fn find_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: Option<&Map<String, Value>>,
        _: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        Err(WorkflowError::Timeout(
            "the read ran out of time".to_string(),
        ))
    }
    async fn update_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        Ok(0)
    }
    async fn delete_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        Ok(0)
    }
}

/// A trigger's read of its record that runs out of time ends the run as
/// timed out, as Node's run ends on the TimeoutException its trigger throws
/// on; any other failure of it is an error.
#[tokio::test]
async fn a_trigger_whose_read_runs_out_of_time_ends_the_run_as_timed_out() -> TestResult {
    let mut trigger = node(
        "t",
        "label-on-create",
        json!({ "select": { "name": true } }),
    );
    trigger.is_trigger = true;
    let mut looked_up = workflow("looked-up", vec![trigger], Vec::new());
    looked_up.trigger_id = Some("label-on-create".to_string());
    let (mut engine, _) = engine_with(vec![looked_up]);
    engine.model_store = Arc::new(TimedOutDatabase);
    let mut run = request("looked-up");
    run.data = json!({ "_id": "00000000-0000-4000-8000-000000000001" }).into();
    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Timeout);
    let trace: Vec<(&str, &str)> = log
        .step_trace
        .iter()
        .map(|entry| (entry.node_id.as_str(), entry.status.as_str()))
        .collect();
    assert_eq!(trace, [("t", "Error")]);
    assert_eq!(said(&log).last(), Some(&"Workflow Timed out."));
    // The step that stopped the run says why.
    let why = log.step_trace[0].error_message.as_deref();
    assert!(why.is_some_and(|why| said(&log).contains(&why)), "{why:?}");
    assert_eq!(why_it_stopped(&log), None);
    Ok(())
}

/// Somebody who may run a workflow sees of its record what the workflow was made to pass on. The
/// Dashboard sends the trigger's settings back with a run by hand, and a run may say others.
#[tokio::test]
async fn a_run_by_hand_passes_on_the_fields_its_trigger_names_and_no_others() -> TestResult {
    const MONITOR: &str = "00000000-0000-4000-8000-000000000001";
    const KEY: &str = "00000000-0000-4000-8000-00000000cafe";
    let on_monitor = |trigger_id: &str, settings: Value| {
        let mut trigger = node("t", trigger_id, settings);
        trigger.is_trigger = true;
        let mut workflow = workflow(trigger_id, vec![trigger], Vec::new());
        workflow.trigger_id = Some(trigger_id.to_string());
        workflow
    };
    let (mut engine, _) = engine_with(vec![
        on_monitor("monitor-on-create", json!({ "select": { "name": true } })),
        on_monitor("monitor-on-delete", json!({})),
    ]);
    let monitors = InMemoryBaseModelStore::default();
    let monitor = Map::from_iter([
        ("name".to_string(), json!("Checkout")),
        ("incomingRequestSecretKey".to_string(), json!(KEY)),
    ]);
    monitors.seed_record("Monitor", "project", MONITOR, monitor, false);
    engine.model_store = Arc::new(monitors);

    let its_name = json!({ "_id": MONITOR, "name": "Checkout" });
    let its_id = json!({ "_id": MONITOR });
    for (trigger_id, select, passed_on) in [
        ("monitor-on-create", json!({ "name": true }), &its_name),
        (
            "monitor-on-create",
            json!({ "incomingRequestSecretKey": true }),
            &its_name,
        ),
        (
            "monitor-on-create",
            json!("{\"incomingRequestSecretKey\": true}"),
            &its_name,
        ),
        (
            "monitor-on-delete",
            json!({ "incomingRequestSecretKey": true }),
            &its_id,
        ),
    ] {
        let mut run = request(trigger_id);
        run.data = json!({ "_id": MONITOR, "select": select, "listen-on": select }).into();
        let log = engine.execute(run).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
        let trace = serde_json::to_value(&log.step_trace)?;
        assert_eq!(
            trace["steps"][0]["returnValues"]["model"], *passed_on,
            "{trigger_id} with {select}: {trace}"
        );
        assert!(!log.logs.contains(KEY), "{}", log.logs);
        assert!(!trace.to_string().contains(KEY), "{trace}");
    }
    Ok(())
}

/// A JSON argument whose text does not read as JSON stops the run before its
/// step starts, as Node's `getComponentArguments` stops it: the trace ends on
/// that step, failed, and a sensitive argument's text is never said.
#[tokio::test]
async fn an_argument_that_is_not_json_stops_the_run_before_its_step() -> TestResult {
    let text = "{{local.components.t.returnValues.text}}";
    let (engine, _) = engine_with(vec![
        workflow(
            "plain",
            vec![
                node("t", "manual", json!({})),
                node("m", "merge-json", json!({ "json1": text, "json2": "{}" })),
                node("after", "log", json!({ "value": "after" })),
            ],
            vec![edge("t", "success", "m"), edge("m", "success", "after")],
        ),
        workflow(
            "sensitive",
            vec![
                node("t", "manual", json!({})),
                node(
                    "ai",
                    "ai-generate-text",
                    json!({ "prompt": "p", "context": text }),
                ),
            ],
            vec![edge("t", "success", "ai")],
        ),
    ]);
    let failed_step = |log: &WorkflowLogRecord| {
        log.step_trace.last().map(|entry| {
            (
                entry.node_id.clone(),
                entry.status.clone(),
                entry.execute_port.clone(),
                entry.arguments.clone(),
                entry.error_message.clone().unwrap_or_default(),
            )
        })
    };

    let mut run = request("plain");
    run.data = json!({ "text": "not json" }).into();
    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    assert_eq!(steps(&log), ["t", "m"]);
    let (node_id, status, port, arguments, message) = failed_step(&log).ok_or("no trace")?;
    assert_eq!(
        (node_id.as_str(), status.as_str(), port.as_str(), arguments),
        ("m", "Error", "", JsObject::new().into())
    );
    assert!(
        message.starts_with("Invalid JSON provided for argument json1. JSON parse error: ")
            && message.ends_with(". JSON: not json"),
        "{message}"
    );
    assert!(log.logs.contains(&message));

    let mut run = request("sensitive");
    run.data = json!({ "text": "token {" }).into();
    let log = engine.execute(run).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error);
    let (node_id, _, _, _, message) = failed_step(&log).ok_or("no trace")?;
    assert_eq!(
        (node_id.as_str(), message.as_str()),
        (
            "ai",
            "Invalid JSON provided for sensitive argument context. The value has been redacted."
        )
    );
    assert!(log.logs.ends_with(&message));
    Ok(())
}

/// Each run and each component it ran is counted in OneUptime's own metrics, as Node's
/// `RunWorkflow` counted them: a run by its outcome and mode, a component by its id and outcome.
/// The counters are this process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn each_run_and_each_component_is_counted_as_node_counted_them() -> TestResult {
    let trigger = || node("t", "manual", json!({}));
    let (engine, _store) = engine_with(vec![
        workflow(
            "logs",
            vec![trigger(), node("l", "log", json!({ "text": "ran" }))],
            vec![edge("t", "success", "l")],
        ),
        workflow(
            "unknown",
            vec![trigger(), node("x", "no-such-step", json!({}))],
            vec![edge("t", "success", "x")],
        ),
    ]);
    let ran = engine.execute(request("logs")).await?;
    assert_eq!(ran.workflow_status, WorkflowStatus::Success);
    let live = |outcome: &'static str| [("outcome", outcome), ("mode", "live")];
    assert_eq!(WORKFLOW_RUN_COUNT.sum_of(&live("success")), 1.0);
    assert_eq!(WORKFLOW_RUN_DURATION.count_of(&live("success")), 1);
    let component = [("workflow.component.id", "log"), ("outcome", "success")];
    assert_eq!(WORKFLOW_COMPONENT_COUNT.sum_of(&component), 1.0);
    assert_eq!(WORKFLOW_COMPONENT_DURATION.count_of(&component), 1);

    // A step the run does not know stops it: an error, and no component run.
    let stopped = engine.execute(request("unknown")).await?;
    assert_eq!(stopped.workflow_status, WorkflowStatus::Error);
    assert_eq!(WORKFLOW_RUN_COUNT.sum_of(&live("error")), 1.0);
    assert_eq!(
        WORKFLOW_COMPONENT_COUNT.sum_of(&[
            ("workflow.component.id", "no-such-step"),
            ("outcome", "error")
        ]),
        0.0
    );

    // A test run is counted under its mode.
    let mut test_run = request("logs");
    test_run.is_test_run = true;
    engine.execute(test_run).await?;
    assert_eq!(
        WORKFLOW_RUN_COUNT.sum_of(&[("outcome", "success"), ("mode", "test_run")]),
        1.0
    );
    Ok(())
}

/// With `OPENTELEMETRY_WORKFLOW_ATTRIBUTES`, a run is counted with its workflow's id and name, so
/// an operator can tell which one failed (#14848).
#[tokio::test]
async fn a_run_is_counted_with_its_workflow_where_an_operator_asks_for_it() -> TestResult {
    let mut nightly = workflow(
        "nightly",
        vec![
            node("t", "manual", json!({})),
            node("x", "no-such-step", json!({})),
        ],
        vec![edge("t", "success", "x")],
    );
    nightly.name = "Nightly sync".to_string();
    let (mut engine, _store) = engine_with(vec![nightly]);
    let named = [
        ("outcome", "error"),
        ("mode", "live"),
        ("workflow.id", "nightly"),
        ("workflow.name", "Nightly sync"),
    ];
    for (setting, counted) in [(None, 0.0), (Some("false"), 0.0), (Some("true"), 1.0)] {
        engine.config = ou_workflow::engine::WorkflowEngineConfig::from_lookup(|key| {
            let is_asked = key == ou_workflow::engine::WORKFLOW_ATTRIBUTES_SETTING;
            setting.filter(|_| is_asked).map(str::to_string)
        });
        engine.execute(request("nightly")).await?;
        assert_eq!(WORKFLOW_RUN_COUNT.sum_of(&named), counted, "{setting:?}");
    }
    assert_eq!(WORKFLOW_RUN_DURATION.count_of(&named), 1);
    // The other two say no workflow.
    assert_eq!(WORKFLOW_RUN_COUNT.sum_of(&named[..2]), 2.0);
    Ok(())
}

/// An unknown component anywhere in the graph — even downstream of a side-effect step or
/// colliding on a duplicate node ID — must abort the run before ANY upstream step executes.
#[tokio::test]
async fn unknown_component_fails_before_executing_upstream_side_effects() -> TestResult {
    let trigger = || node("t", "manual", json!({}));
    let side_effect = || {
        node(
            "notify",
            "slack-send-message-to-channel",
            json!({
                "webhook-url": "https://hooks.slack.com/services/T0/B0/X",
                "text": "must not fire",
            }),
        )
    };
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(workflow(
        "upstream-side-effect",
        vec![
            trigger(),
            side_effect(),
            node("bad", "definitely-unknown-component", json!({})),
        ],
        vec![edge("t", "success", "notify"), edge("notify", "out", "bad")],
    ));
    store.upsert_workflow(workflow(
        "duplicate-id-unknown",
        vec![
            trigger(),
            side_effect(),
            // Duplicate node ID with an unknown component must not slip past upfront validation.
            node("notify", "definitely-unknown-component", json!({})),
        ],
        vec![edge("t", "success", "notify")],
    ));

    let backend = Arc::new(RecordingIntegrationBackend::default());
    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as _,
        Arc::new(InMemoryWorkflowQueue::default()) as _,
    );
    engine.integration_backend = Arc::clone(&backend) as Arc<dyn IntegrationBackend>;

    for wf_id in ["upstream-side-effect", "duplicate-id-unknown"] {
        let log = engine.execute(request(wf_id)).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Error, "{wf_id}");
        assert_eq!(
            said(&log),
            ["Metadata not found for definitely-unknown-component"],
            "{wf_id}"
        );
        assert!(steps(&log).is_empty(), "{wf_id}: no step should run");
        assert!(log.completed_at.is_some(), "{wf_id}");
    }
    assert!(
        backend.calls.lock().is_empty(),
        "upstream integration side-effect step must never execute when graph has an unknown component"
    );
    Ok(())
}

/// Regression for A4-T6-04: blocked projects must be refused in `check_preflight` both on
/// initial start (queued or unlogged) and on resume from `Waiting`, failing with
/// `WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE` and clearing `resume_data`/`resume_at`.
#[tokio::test]
async fn blocked_project_cancels_queued_fresh_and_resuming_runs() -> TestResult {
    let (engine, store) = engine_with(vec![workflow(
        "wf-sleep",
        vec![
            node("t", "manual", json!({})),
            node("s", "sleep", json!({ "seconds": 5 })),
            node("l", "log", json!({ "value": "after-sleep" })),
        ],
        vec![edge("t", "success", "s"), edge("s", "out", "l")],
    )]);

    // 1. Fresh run without a pre-existing log on a blocked project returns ProjectBlocked.
    store.set_project_blocked("project", true);
    let err = engine
        .execute(request("wf-sleep"))
        .await
        .err()
        .ok_or("expected ProjectBlocked")?;
    assert_eq!(
        err,
        WorkflowError::ProjectBlocked(WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE.to_string())
    );

    // 2. Queued run (pre-existing Scheduled log) on a blocked project fails with Error + message.
    let queued_log = log_record("log-queued", "wf-sleep", WorkflowStatus::Scheduled);
    store.save_log(queued_log).await?;
    let mut queued_req = request("wf-sleep");
    queued_req.workflow_log_id = Some("log-queued".to_string());
    let stopped = engine.execute(queued_req).await?;
    assert_eq!(stopped.workflow_status, WorkflowStatus::Error);
    assert!(stopped
        .logs
        .contains(WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE));
    assert!(stopped.resume_data.is_none());
    assert!(stopped.resume_at.is_none());
    assert!(stopped.step_trace.is_empty());

    // 3. Run enters Waiting while unblocked, then project is blocked before resume.
    store.set_project_blocked("project", false);
    let waiting = engine.execute(request("wf-sleep")).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    assert!(waiting.resume_data.is_some());
    assert!(waiting.resume_at.is_some());

    store.set_project_blocked("project", true);
    let mut resume_req = request("wf-sleep");
    resume_req.workflow_log_id = Some(waiting.id.clone());
    let cancelled = engine.execute(resume_req).await?;
    assert_eq!(cancelled.workflow_status, WorkflowStatus::Error);
    assert!(cancelled
        .logs
        .contains(WORKFLOW_PROJECT_BLOCKED_BEFORE_RUN_MESSAGE));
    assert!(cancelled.resume_data.is_none());
    assert!(cancelled.resume_at.is_none());
    assert!(
        !cancelled.logs.contains("after-sleep"),
        "post-sleep step must not execute for a blocked project"
    );
    Ok(())
}

/// Regression for A4-T6-05:
/// 1. A failing step's entry and lines never show its sensitive settings or a sensitive value of
///    an earlier step.
/// 2. What a run wrote before is hidden again each time it is saved, so secrets added or rotated
///    before it went on, or marked sensitive later, are scrubbed from its earlier steps too.
#[tokio::test]
async fn step_error_and_save_suspend_redact_sensitive_args_carried_values_and_prior_trace(
) -> TestResult {
    #[derive(Debug)]
    struct FailingEmailAndAiBackend;

    #[async_trait]
    impl IntegrationBackend for FailingEmailAndAiBackend {
        async fn execute_integration(
            &self,
            _component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            Ok(json!({}))
        }

        async fn execute_step(
            &self,
            component_id: &str,
            _args: &Map<String, Value>,
            _ctx: &mut ComponentRunContext<'_>,
        ) -> Result<ou_workflow::ComponentRunOutcome, WorkflowError> {
            match component_id {
                "ai-generate-text" => Ok(ou_workflow::ComponentRunOutcome::ok(
                    "success",
                    json!({ "response": "SUPER_CARRIED_AI_TOKEN_12345" }),
                )),
                "send-email" => Err(WorkflowError::ServiceUnavailable(
                    "SMTP rejected SUPER_CARRIED_AI_TOKEN_12345".to_string(),
                )),
                _ => Ok(ou_workflow::ComponentRunOutcome::ok("success", json!({}))),
            }
        }
    }

    let (mut engine, store) = engine_with(vec![
        workflow(
            "wf-error-redact",
            vec![
                node("t", "manual", json!({})),
                node(
                    "ai",
                    "ai-generate-text",
                    json!({ "prompt": "secret prompt" }),
                ),
                node(
                    "mail",
                    "send-email",
                    json!({
                        "to": "ops@example.com",
                        "subject": "Alert {{local.components.ai.returnValues.response}}",
                        "smtp-password": "RAW_SMTP_PASSWORD_999"
                    }),
                ),
            ],
            vec![edge("t", "success", "ai"), edge("ai", "success", "mail")],
        ),
        workflow(
            "wf-reredact-trace",
            vec![
                node("t", "manual", json!({})),
                node("l1", "log", json!({ "value": "before ROTATED_SECRET_XYZ" })),
                node("s", "sleep", json!({ "seconds": 5 })),
                node("l2", "log", json!({ "value": "after" })),
            ],
            vec![
                edge("t", "success", "l1"),
                edge("l1", "out", "s"),
                edge("s", "out", "l2"),
            ],
        ),
    ]);
    engine.integration_backend = Arc::new(FailingEmailAndAiBackend);

    // 1. Failing send-email step must redact BOTH its sensitive arg (`smtp-password`)
    //    AND the carried sensitive value from upstream `ai-generate-text` (`response`)!
    let err_log = engine.execute(request("wf-error-redact")).await?;
    assert_eq!(err_log.workflow_status, WorkflowStatus::Error);
    let mail_entry = err_log
        .step_trace
        .iter()
        .find(|s| s.node_id == "mail")
        .ok_or("missing mail trace entry")?;
    assert_eq!(mail_entry.arguments["smtp-password"], json!("[REDACTED]"));
    let trace_json = serde_json::to_string(&err_log.step_trace)?;
    assert!(
        !trace_json.contains("RAW_SMTP_PASSWORD_999"),
        "sensitive argument leaked into step_trace: {trace_json}"
    );
    assert!(
        !trace_json.contains("SUPER_CARRIED_AI_TOKEN_12345"),
        "carried sensitive value leaked into step_trace on step error: {trace_json}"
    );
    for secret in ["RAW_SMTP_PASSWORD_999", "SUPER_CARRIED_AI_TOKEN_12345"] {
        assert!(!err_log.logs.contains(secret), "{}", err_log.logs);
    }

    // 2. Prior step trace entry written before a secret variable existed must be re-redacted
    //    on resume/finalize when that secret variable is now present!
    let waiting = engine.execute(request("wf-reredact-trace")).await?;
    assert_eq!(waiting.workflow_status, WorkflowStatus::Waiting);
    assert!(serde_json::to_string(&waiting.step_trace)?.contains("ROTATED_SECRET_XYZ"));

    store.upsert_variable(WorkflowVariable {
        id: "v-rot".to_string(),
        project_id: "project".to_string(),
        workflow_id: None,
        name: "rotated".to_string(),
        content: "ROTATED_SECRET_XYZ".to_string(),
        is_secret: true,
        variable_type: ou_workflow::WorkflowVariableType::Text,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    });
    let mut resume = request("wf-reredact-trace");
    resume.workflow_log_id = Some(waiting.id.clone());
    let done = engine.execute(resume).await?;
    assert_eq!(done.workflow_status, WorkflowStatus::Success);
    let final_trace_json = serde_json::to_string(&done.step_trace)?;
    assert!(
        !final_trace_json.contains("ROTATED_SECRET_XYZ"),
        "finalize_and_save must re-redact prior step_trace entries: {final_trace_json}"
    );
    assert!(!done.logs.contains("ROTATED_SECRET_XYZ"), "{}", done.logs);
    assert!(final_trace_json.contains("[REDACTED]"));
    Ok(())
}

/// A run due later in its minute has no row before it starts. It gets one then, if it may start:
/// one whose workflow is off, archived or gone by then, or whose project is blocked, is passed
/// over, and one the project's plan refuses says so in the workflow's logs. None is a failed job.
#[tokio::test]
async fn a_run_due_later_in_its_minute_is_let_in_when_it_starts() -> TestResult {
    let store = Arc::new(TestStore::default());
    let mut scheduled = workflow(
        "wf",
        vec![
            node("t", "schedule", json!({})),
            node("l", "log", json!({ "value": "ran" })),
        ],
        vec![edge("t", "execute", "l")],
    );
    scheduled.graph.nodes[0].is_trigger = true;
    scheduled.trigger_id = Some("schedule".to_string());
    scheduled
        .trigger_arguments
        .insert("schedule".to_string(), json!("59 59 23 31 12 *"));
    store.inner.upsert_workflow(scheduled.clone());

    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let new_years_eve = "2026-12-31T23:59:00Z".parse()?;
    let report = WorkflowScheduler::tick(store.as_ref(), queue.as_ref(), new_years_eve).await?;
    assert_eq!((report.due, report.enqueued), (1, 1));
    let job = queue.pop_front().ok_or("the run at 23:59:59")?;
    assert_eq!(job.delay_ms, 59_000);
    let payload = PgWorkflowQueue::build_enqueue_job(&job).payload;
    let logs = || store.inner.list_logs_for_workflow("wf", 10);
    assert_eq!(logs().await?.len(), 0);

    let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
    let executor = WorkflowJobExecutor::new(Arc::new(engine));
    let begin = || {
        let deadline = JobDeadline::with_timeout(Duration::from_secs(60));
        executor.run(WorkerJobContext::new(
            WORKFLOW_RUN_JOB_NAME,
            QueueName::Workflow,
            payload.clone(),
            deadline,
        ))
    };
    begin().await?;
    let ran = logs().await?;
    assert_eq!(ran.len(), 1);
    assert_eq!(ran[0].workflow_status, WorkflowStatus::Success);
    assert!(ran[0].logs.contains("ran"), "{}", ran[0].logs);

    let mut off = scheduled.clone();
    off.is_enabled = false;
    let mut archived = scheduled.clone();
    archived.is_archived = true;
    for changed in [off, archived] {
        store.inner.upsert_workflow(changed);
        begin().await?;
    }
    store.inner.upsert_workflow(scheduled);
    store.inner.set_project_blocked("project", true);
    begin().await?;
    store.inner.set_project_blocked("project", false);
    assert_eq!(logs().await?.len(), 1);

    *store.plan_refusal.lock() = Some("No runs are left this month.".to_string());
    begin().await?;
    let refused = logs().await?;
    let refused = refused
        .iter()
        .find(|log| log.id != ran[0].id)
        .ok_or("the refused run")?;
    assert_eq!(
        refused.workflow_status,
        WorkflowStatus::WorkflowCountExceeded
    );
    assert!(refused.logs.ends_with("No runs are left this month."));
    Ok(())
}
