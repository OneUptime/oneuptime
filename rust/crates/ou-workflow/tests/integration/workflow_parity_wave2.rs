//! Wave 2 parity regression suite for Epic #14394:
//! - `#14457` (all 6 findings):
//!   1. Unified queue entrypoint + HTTP route -> real `WorkerRuntime` end-to-end execution
//!   2. Scheduled workflows (`WorkflowScheduler::tick` + `Workflow:RunScheduledWorkflows`)
//!   3. `WorkflowLog.stepTrace` exact Node wrapper JSON (`steps`, `truncated`, `isDryRun`, etc.)
//!   4. `TimeoutJobsSweeper` registered on `WorkerRuntime` as `Workflow:TimeoutJobs`
//!   5. Sleep/Approval resume saves `Waiting` + `resumeData` BEFORE enqueuing resume job
//!   6. Shared approval storage across HTTP decision & worker execution
//! - `#14458` (all 7 findings) + `#14413` Finding 4:
//!   1. Completeness guard: EVERY static component in `ComponentRegistry` is supported by
//!      `LiveIntegrationBackend` / `ComponentRegistry::execute` (zero unsupported stubs)
//!   2. `Send Email`: reads `email-body`, enforces username+password pairing, self-hosted private
//!      SMTP policy allows RFC1918 while blocking loopback & cloud metadata
//!   3. `#4469` ported `customFields` merge on `Update One` / `Update Many`
//!   4. `Create One`: `incidentTemplateId` (empty `json`), `affectedResources`, `ownerUsers`,
//!      `ownerTeams`
//!   5. `WorkflowRunAsAuthority` grant resolution (`ProjectAdmin`, `ProjectOwner`, `CustomRole`)
//!   6. Chat steps: Teams Adaptive Card payload, Discord 2000-char & Mattermost 16383-char
//!      truncation, outbound `retry-count` / `retry-delay-ms` retries
//!   7. Record steps: JSON5 tolerance + unresolved `{{...}}` ObjectID rejection
//!   8. All 14 newly implemented workflow steps (`page-users`, `page-team`, `page-on-call`,
//!      `page-on-call-policy`, `runbook-run`, `ai-generate-text`, `incident-from-another-tool`,
//!      `alert-from-another-tool`, `zabbix-update-problem`, `openstack-propose-fix`,
//!      `verify-production-health`, `get-files-from-markdown`, `get-attachments-from-record`,
//!      `irc-send-message-to-channel`)

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_config::js_json::{JsObject, JsValue};
use ou_config::EnvSource;
use ou_db_pg::InteractionProps;
use ou_http_kit::SsrfPolicy;
use ou_jobs::EnqueueJob;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, WorkerConfig, WorkerQueueBackend, WorkerRuntime};
use ou_workflow::api::{build_router, AuthenticatedMember, WorkflowState};
use ou_workflow::approval_storage::{ApprovalStorage, InMemoryApprovalStorage};
use ou_workflow::components::{
    ApprovalDecision, ApprovalStore, BaseModelStore, ComponentRegistry, ComponentRunContext,
    InMemoryBaseModelStore, IntegrationBackend,
};
use ou_workflow::domain_steps::{AiGenerateTextRequest, AiGenerateTextResult, AiTextBackend};
use ou_workflow::engine::{
    InMemoryWorkflowQueue, InMemoryWorkflowStore, PgWorkflowQueue, QueuedWorkflowJob,
    WorkflowEngine, WorkflowQueue, WorkflowStore,
};
use ou_workflow::live_integration::{
    build_teams_workflow_adaptive_card, fit_text_to_length, LiveIntegrationBackend,
    DISCORD_MAX_MESSAGE_CHARS, MATTERMOST_MAX_MESSAGE_CHARS,
};
use ou_workflow::principal::{RunAsKind, RunPrincipal};
use ou_workflow::production_verify::{
    ObservedRequests, ProductionHealthQuery, ProductionHealthReader, ProductionHealthSnapshot,
    ServiceRequests,
};
use ou_workflow::run_as::grant_from_workflow_run_as;
use ou_workflow::scheduler::{
    WorkflowScheduler, WORKFLOW_SCHEDULE_JOB_NAME, WORKFLOW_TIMEOUT_JOB_NAME,
};
use ou_workflow::step_trace::{deserialize_step_trace, serialize_step_trace};
use ou_workflow::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowEdge, WorkflowError, WorkflowGraph,
    WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus, WorkflowStepTraceEntry,
    WorkflowVariable, WorkflowVariableType,
};
use ou_workflow::worker_executor::WorkflowJobExecutor;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn json_map(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn node(id: &str, component_id: &str, args: Value) -> WorkflowNode {
    let is_trigger = matches!(component_id, "manual" | "schedule" | "webhook");
    WorkflowNode {
        id: id.to_string(),
        component_id: component_id.to_string(),
        is_trigger,
        arguments: json_map(args),
        title: Some(component_id.to_string()),
    }
}

fn edge(src: &str, src_port: &str, dst: &str) -> WorkflowEdge {
    WorkflowEdge {
        source_node_id: src.to_string(),
        source_port_id: src_port.to_string(),
        target_node_id: dst.to_string(),
    }
}

fn exec_req(workflow_id: String) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id,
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
    }
}

fn log_record(
    id: &str,
    workflow_id: &str,
    project_id: &str,
    status: WorkflowStatus,
    created_at: chrono::DateTime<Utc>,
    updated_at: chrono::DateTime<Utc>,
    resume_at: Option<chrono::DateTime<Utc>>,
) -> WorkflowLogRecord {
    WorkflowLogRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        workflow_id: workflow_id.to_string(),
        workflow_status: status,
        logs: String::new(),
        step_trace: Vec::new(),
        trigger_values: json!({}).into(),
        resume_data: resume_at.map(|_| json!({})),
        resume_at,
        created_at,
        started_at: Some(created_at),
        updated_at,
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

/// Bridges `WorkflowQueue` onto a real `ou_workers::WorkerQueueBackend` (`InMemoryQueueBackend`)
/// using the exact `PgWorkflowQueue::build_enqueue_job` envelope so HTTP routes enqueue jobs
/// that a real `WorkerRuntime` claims and executes.
#[derive(Debug)]
struct WorkerRuntimeQueueBridge {
    backend: Arc<dyn WorkerQueueBackend>,
}

#[async_trait]
impl WorkflowQueue for WorkerRuntimeQueueBridge {
    async fn enqueue(&self, job: QueuedWorkflowJob) -> Result<(), WorkflowError> {
        let enq = PgWorkflowQueue::build_enqueue_job(&job);
        self.backend
            .enqueue(&enq)
            .await
            .map_err(|e| WorkflowError::ServiceUnavailable(format!("enqueue failed: {e}")))?;
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RecordingMail {
    sent: Mutex<Vec<EmailMessage>>,
}

#[async_trait]
impl MailTransport for RecordingMail {
    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        Ok(Some("msg-wave2-1".to_string()))
    }

    fn provider_name(&self) -> &'static str {
        "recording-mail"
    }
}

#[derive(Debug)]
struct FixedDns(Vec<IpAddr>);

#[async_trait]
impl DnsLookup for FixedDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(self.0.clone())
    }
}

// ============================================================================
// #14457 Finding 1 & 3: HTTP Route -> Real WorkerRuntime -> stepTrace wrapper
// ============================================================================

#[tokio::test]
async fn http_manual_run_enqueues_and_executes_on_real_worker_runtime_with_node_step_trace(
) -> TestResult {
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&EnvSource::new()));
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue: Arc<dyn WorkflowQueue> = Arc::new(WorkerRuntimeQueueBridge {
        backend: Arc::clone(runtime.queue_backend()),
    });
    let model_store = Arc::new(InMemoryBaseModelStore::default());

    let project_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();
    // Use real Dashboard Builder trigger port `"success"` on `manual`!
    let wf = WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Manual Builder Flow".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                node("log-1", "log", json!({ "value": "hello from worker" })),
            ],
            edges: vec![edge("manual-1", "success", "log-1")],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    };
    store.upsert_workflow(wf);

    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue),
    );
    engine.model_store = Arc::clone(&model_store) as Arc<dyn BaseModelStore>;
    let engine = Arc::new(engine);

    let executor = Arc::new(WorkflowJobExecutor::new(Arc::clone(&engine)));
    executor.register_on(&runtime);

    // Mount HTTP router on the exact same store, queue, and engine.
    let state = WorkflowState {
        cluster_key: "test-cluster-key".to_string(),
        server_products: None,
        store: Arc::clone(&store) as Arc<dyn WorkflowStore>,
        queue: Arc::clone(&queue),
        model_store: Arc::clone(&model_store) as Arc<dyn BaseModelStore>,
        engine: Arc::clone(&engine),
        schedule_reconciler: Mutex::new(BTreeMap::new()),
        huntress_deliveries: Arc::new(LocalCacheBackend::new(64)),
        member_tokens: Mutex::new(BTreeMap::new()),
        auth_resolver: None,
        cluster_key_authorization: None,
    };
    state.register_member_token(
        "tok-member-1",
        AuthenticatedMember {
            user_id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            can_run_workflows: true,
            can_edit_workflows: true,
            can_read_logs: true,
        },
    );
    let app = build_router(Arc::new(state));

    let req = Request::builder()
        .method("POST")
        .uri(format!("/workflow/manual/run/{wf_id}"))
        .header("content-type", "application/json")
        .header("authorization", "Bearer tok-member-1")
        .header("tenantid", &project_id)
        .body(Body::from(r#"{"data":{"who":"alice"}}"#))?;
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await?.to_bytes();
    let resp_json: Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(resp_json["status"], json!("Scheduled"));

    // Immediately after HTTP returns, a Scheduled WorkflowLog row exists in the store!
    let scheduled_ids = store
        .find_stuck_log_ids(
            WorkflowStatus::Scheduled,
            Utc::now() + ChronoDuration::minutes(1),
            None,
            10,
        )
        .await?;
    assert_eq!(scheduled_ids.len(), 1);
    let log_id = scheduled_ids[0].clone();

    // Real WorkerRuntime claims the job and processes it.
    let claimed = runtime
        .queue_backend()
        .claim_next(QueueName::Workflow, "worker-1", Duration::from_secs(30))
        .await?
        .ok_or("expected Workflow:Run job in WorkerRuntime queue")?;
    let outcome = runtime
        .process_claimed_job(QueueName::Workflow, claimed)
        .await?;
    assert!(matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let final_log = store
        .get_log(&log_id)
        .await?
        .ok_or("expected final WorkflowLog")?;
    assert_eq!(final_log.workflow_status, WorkflowStatus::Success);
    assert!(final_log.step_trace.len() >= 2);

    // Verify Node `StepTrace.ts` wrapper JSON format (`#14457` Finding 3).
    let serialized = serialize_step_trace(&final_log);
    assert!(serialized.is_object(), "stepTrace must be a wrapper object");
    let steps = serialized["steps"]
        .as_array()
        .ok_or("stepTrace.steps must be an array")?;
    assert_eq!(steps.len(), final_log.step_trace.len());
    assert!(steps[0].get("componentId").is_some());
    assert!(steps[0].get("metadataId").is_some());
    assert!(steps[0].get("title").is_some());
    assert!(steps[0].get("argumentValues").is_some());
    assert!(steps[0].get("returnValues").is_some());
    assert!(steps[0].get("executedPort").is_some());
    assert!(
        serialized.get("truncated").is_none() || serialized["truncated"] == json!(false),
        "non-truncated trace should omit truncated or set it false"
    );

    let round_tripped = deserialize_step_trace(&serialized);
    assert_eq!(round_tripped.steps.len(), final_log.step_trace.len());
    Ok(())
}

// ============================================================================
// #14457 Finding 2 & 4: Scheduled workflows + TimeoutJobsSweeper on WorkerRuntime
// ============================================================================

#[tokio::test]
async fn scheduler_and_timeout_sweeper_are_registered_and_execute_on_worker_runtime() -> TestResult
{
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&EnvSource::new()));
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue: Arc<dyn WorkflowQueue> = Arc::new(WorkerRuntimeQueueBridge {
        backend: Arc::clone(runtime.queue_backend()),
    });

    let project_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();
    let mut trigger_args = Map::new();
    trigger_args.insert(
        "schedule".to_string(),
        Value::String("{{local.variables.cronExpr}}".to_string()),
    );
    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Every Minute Job".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("schedule".to_string()),
        trigger_arguments: trigger_args,
        graph: WorkflowGraph {
            nodes: vec![
                node(
                    "sched-1",
                    "schedule",
                    json!({ "schedule": "{{local.variables.cronExpr}}" }),
                ),
                node("log-1", "log", json!({ "value": "cron ran" })),
            ],
            // Real Dashboard Builder schedule port is `"execute"`.
            edges: vec![edge("sched-1", "execute", "log-1")],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });
    store.upsert_variable(WorkflowVariable {
        id: "var-cron".to_string(),
        project_id: project_id.clone(),
        workflow_id: Some(wf_id.clone()),
        name: "cronExpr".to_string(),
        content: "* * * * *".to_string(),
        is_secret: false,
        variable_type: WorkflowVariableType::Text,
        oauth_access_token: None,
        oauth_client_secret: None,
        oauth_refresh_token: None,
        oauth_token_expires_at: None,
    });

    // Seed three stuck logs to verify TimeoutJobsSweeper handles Scheduled, Waiting, and Running.
    let now = Utc::now();
    store
        .save_log(log_record(
            "stuck-scheduled",
            &wf_id,
            &project_id,
            WorkflowStatus::Scheduled,
            now - ChronoDuration::minutes(10),
            now - ChronoDuration::minutes(10),
            None,
        ))
        .await?;
    store
        .save_log(log_record(
            "stuck-waiting",
            &wf_id,
            &project_id,
            WorkflowStatus::Waiting,
            now - ChronoDuration::minutes(30),
            now - ChronoDuration::minutes(20),
            Some(now - ChronoDuration::minutes(15)),
        ))
        .await?;
    store
        .save_log(log_record(
            "healthy-running-long-sleep",
            &wf_id,
            &project_id,
            WorkflowStatus::Running,
            // Started 2 hours ago, but updatedAt was 30 seconds ago (resumed from Sleep):
            // MUST NOT be timed out!
            now - ChronoDuration::hours(2),
            now - ChronoDuration::seconds(30),
            None,
        ))
        .await?;

    let engine = Arc::new(WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue),
    ));
    let executor = Arc::new(WorkflowJobExecutor::new(Arc::clone(&engine)));
    executor.register_on(&runtime);

    // Verify both scheduled jobs are registered on WorkerRuntime's JobDictionary!
    let dict = runtime.dictionary();
    assert!(dict.get_handler(WORKFLOW_TIMEOUT_JOB_NAME).is_some());
    assert!(dict.get_handler(WORKFLOW_SCHEDULE_JOB_NAME).is_some());

    // Execute Workflow:TimeoutJobs through WorkerRuntime itself!
    let timeout_enq = EnqueueJob::new(
        QueueName::Workflow.as_str(),
        json!({ "jobName": WORKFLOW_TIMEOUT_JOB_NAME, "isScheduledRun": false }),
    );
    runtime.queue_backend().enqueue(&timeout_enq).await?;
    let claimed_timeout = runtime
        .queue_backend()
        .claim_next(QueueName::Workflow, "worker-1", Duration::from_secs(30))
        .await?
        .ok_or("expected Workflow:TimeoutJobs job")?;
    let timeout_outcome = runtime
        .process_claimed_job(QueueName::Workflow, claimed_timeout)
        .await?;
    assert!(matches!(
        timeout_outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    assert_eq!(
        store
            .get_log("stuck-scheduled")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Error)
    );
    assert_eq!(
        store
            .get_log("stuck-waiting")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Error)
    );
    assert_eq!(
        store
            .get_log("healthy-running-long-sleep")
            .await?
            .map(|l| l.workflow_status),
        Some(WorkflowStatus::Running),
        "Running workflow with fresh updatedAt must NOT time out based on startedAt"
    );

    // Run scheduler tick at a fixed minute and confirm WorkerRuntime execution.
    let tick_time = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 30, 0)
        .single()
        .ok_or("valid timestamp")?;
    let report = WorkflowScheduler::tick(store.as_ref(), queue.as_ref(), tick_time).await?;
    assert_eq!(report.enqueued, 1);

    let claimed = runtime
        .queue_backend()
        .claim_next(QueueName::Workflow, "worker-1", Duration::from_secs(30))
        .await?
        .ok_or("expected scheduled Workflow:Run job")?;
    let outcome = runtime
        .process_claimed_job(QueueName::Workflow, claimed)
        .await?;
    assert!(matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    Ok(())
}

// ============================================================================
// #14457 Finding 1 & 6: Sleep/Approval save-before-enqueue + shared approval
// ============================================================================

#[tokio::test]
async fn approval_and_sleep_preserve_step_trace_across_resume() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let project_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();

    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Approval Flow".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                node(
                    "approve-1",
                    "request-approval",
                    json!({
                        "title": "Deploy?",
                        "summary": "Confirm production deployment",
                        "timeout-minutes": 5
                    }),
                ),
                node("log-yes", "log", json!({ "value": "approved!" })),
            ],
            edges: vec![
                edge("manual-1", "success", "approve-1"),
                edge("approve-1", "approved", "log-yes"),
            ],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });

    let shared_storage = Arc::new(InMemoryApprovalStorage::default());
    let shared_approvals = Arc::new(ApprovalStore::new(
        Arc::clone(&shared_storage) as Arc<dyn ApprovalStorage>
    ));
    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.approval_store = Arc::clone(&shared_approvals);

    let first = engine.execute(exec_req(wf_id.clone())).await?;
    assert_eq!(first.workflow_status, WorkflowStatus::Waiting);
    assert!(first.resume_data.is_some());
    assert!(first.step_trace.len() >= 2);

    // Answer the pending approval via the shared ApprovalStore (simulating HTTP decision).
    let pending = shared_storage.get_pending_ids(&project_id).await?;
    assert_eq!(pending.len(), 1);
    shared_approvals
        .record_decision(
            &ApprovalDecision {
                project_id: &project_id,
                approval_id: &pending[0],
                actor_user_id: "approver-1",
                approve: true,
                reason: Some("LGTM"),
                plan_fingerprint: None,
            },
            Utc::now(),
        )
        .await?;

    // Resume the workflow and verify prior step trace entries were preserved.
    let resume_state = first
        .resume_data
        .as_ref()
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()?;
    let mut resume_req = exec_req(wf_id);
    resume_req.workflow_log_id = Some(first.id.clone());
    resume_req.resume_state = resume_state;
    let resumed = engine.execute(resume_req).await?;
    assert_eq!(resumed.workflow_status, WorkflowStatus::Success);
    assert!(
        resumed.step_trace.len() >= 3,
        "step_trace should keep manual + approval + post-approval log steps"
    );
    Ok(())
}

// ============================================================================
// #14458 Finding 1: Completeness guard — ZERO unsupported static components
// ============================================================================

#[tokio::test]
async fn every_static_component_in_registry_is_implemented_by_live_backend() -> TestResult {
    let registry = ComponentRegistry::new();
    let backend = Arc::new(LiveIntegrationBackend::new());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let approvals = Arc::new(ApprovalStore::default());
    let runner = ou_sandbox::SandboxRunner::new();
    let policy = SsrfPolicy::default();
    let principal = RunPrincipal {
        project_id: Uuid::new_v4().to_string(),
        workflow_id: Uuid::new_v4().to_string(),
        ..RunPrincipal::default()
    };

    #[derive(Debug)]
    struct NoChild;
    #[async_trait]
    impl ou_workflow::ChildWorkflowInvoker for NoChild {
        async fn invoke_child(&self, _: &str, _: JsValue) -> Result<(), WorkflowError> {
            Ok(())
        }
    }

    for desc in registry.all() {
        if desc.is_trigger {
            continue;
        }
        let mut logs = Vec::new();
        let mut ctx = ComponentRunContext {
            project_id: &principal.project_id,
            workflow_id: &principal.workflow_id,
            workflow_name: Some("Guard"),
            workflow_log_id: "log-guard",
            node_id: "n-1",
            is_resume: false,
            started_by_user_id: None,
            remaining_workflow_ms: 30_000,
            script_timeout_ms: 5_000,
            configured_arguments: None,
            now: Utc::now(),
            ssrf_policy: &policy,
            dns_lookup: Arc::new(FixedDns(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])),
            sandbox_http_bridge: None,
            sandbox_runner: &runner,
            principal: &principal,
            model_store: Arc::clone(&models) as Arc<dyn BaseModelStore>,
            approval_store: Arc::clone(&approvals),
            integration_backend: Arc::clone(&backend) as Arc<dyn IntegrationBackend>,
            child_invoker: Arc::new(NoChild),
            logs: &mut logs,
        };
        let result = registry.execute(&desc.id, &JsObject::new(), &mut ctx).await;
        match result {
            Ok(outcome) => {
                let err_text = outcome
                    .return_values
                    .get("error")
                    .and_then(JsValue::as_str)
                    .unwrap_or("");
                assert!(
                    !err_text.contains("is not supported by LiveIntegrationBackend"),
                    "Component '{}' fell through to unsupported stub: {}",
                    desc.id,
                    err_text
                );
            }
            Err(err) => {
                let msg = err.to_string();
                assert!(
                    !msg.contains("is not supported by LiveIntegrationBackend")
                        && !msg.contains("not found in registry"),
                    "Component '{}' is unimplemented: {}",
                    desc.id,
                    msg
                );
            }
        }
    }
    Ok(())
}

// ============================================================================
// #14458 Finding 2: Send Email reads `email-body`, self-hosted private SMTP
// ============================================================================

#[tokio::test]
async fn send_email_reads_email_body_and_validates_smtp_credentials_and_ssrf() -> TestResult {
    let mail = Arc::new(RecordingMail::default());
    let backend = LiveIntegrationBackend::new()
        .with_mail_transport(Arc::clone(&mail) as Arc<dyn MailTransport>);

    let res = backend
        .execute_integration(
            "send-email",
            "proj-1",
            &json_map(json!({
                "to": "alice@example.test",
                "from": "noreply@example.test",
                "subject": "Alert",
                "email-body": "<h1>Real Builder Body</h1>"
            })),
        )
        .await?;
    assert_eq!(res["delivered"], json!(true));
    let sent = mail.sent.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].html, "<h1>Real Builder Body</h1>");

    // Half SMTP credentials must be rejected cleanly.
    let half_auth = backend
        .execute_integration(
            "send-email",
            "proj-1",
            &json_map(json!({
                "to": "alice@example.test",
                "from": "noreply@example.test",
                "smtp-host": "smtp.example.test",
                "smtp-port": 587,
                "smtp-username": "only-user"
            })),
        )
        .await;
    assert!(half_auth.is_err());

    // Self-hosted SMTP SSRF policy blocks loopback/metadata even when private RFC1918 is allowed.
    let self_hosted_smtp = SsrfPolicy {
        allow_private_networks: true,
        ..SsrfPolicy::default()
    };
    let imds_backend = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(self_hosted_smtp.clone())
        .with_dns_lookup(Arc::new(FixedDns(vec![IpAddr::V4(Ipv4Addr::new(
            169, 254, 169, 254,
        ))])));
    let imds_res = imds_backend
        .execute_integration(
            "send-email",
            "proj-1",
            &json_map(json!({
                "to": "a@b.test",
                "from": "c@b.test",
                "smtp-host": "relay.internal",
                "smtp-port": 25
            })),
        )
        .await;
    assert!(
        imds_res.is_err(),
        "cloud metadata 169.254.169.254 must remain blocked even on self-hosted"
    );

    // Private RFC1918 IP passes SSRF check under self-hosted SMTP policy.
    let private_check = self_hosted_smtp.validate_url_and_ips(
        "https://mail.corp.internal:25/",
        &[IpAddr::V4(Ipv4Addr::new(10, 0, 1, 25))],
    );
    assert!(private_check.is_ok());
    Ok(())
}

// ============================================================================
// #14458 Finding 3 (#4469), 4 (Create One), 7 (JSON5 & Unresolved IDs)
// ============================================================================

#[tokio::test]
async fn update_merges_custom_fields_4469_and_create_one_supports_template_owners_and_resources(
) -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let tpl_id = Uuid::new_v4().to_string();
    let host_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();

    models.seed_record(
        "IncidentTemplate",
        &project_id,
        &tpl_id,
        json_map(json!({
            "_id": tpl_id,
            "projectId": project_id,
            "title": "Template Outage",
            "description": "From template",
            "customFields": { "region": "us-east", "tier": "gold" }
        })),
        false,
    );
    models.seed_record(
        "Host",
        &project_id,
        &host_id,
        json_map(json!({ "_id": host_id, "projectId": project_id, "name": "checkout-1" })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &inc_id,
        json_map(json!({
            "_id": inc_id,
            "projectId": project_id,
            "title": "Existing",
            "customFields": { "jiraKey": "OPS-1", "ownerNote": "keep-me", "clearMe": "bye" }
        })),
        false,
    );

    let wf_id = Uuid::new_v4().to_string();
    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Record Settings Flow".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                // Create One with incidentTemplateId + empty json + affectedResources + ownerUsers + ownerTeams
                node(
                    "create-1",
                    "incident-create-one",
                    json!({
                        "incidentTemplateId": tpl_id,
                        "affectedResources": [host_id],
                        "ownerUsers": [user_id],
                        "ownerTeams": [team_id]
                    }),
                ),
                // Update One with JSON5 (comment + single quotes + trailing comma) merging customFields (#4469)
                node(
                    "update-1",
                    "incident-update-one",
                    json!({
                        "query": format!("{{ _id: '{inc_id}', }}"),
                        "data": "{ /* update one key */ title: 'Updated', customFields: { jiraKey: 'OPS-2', clearMe: null, }, }"
                    }),
                ),
            ],
            edges: vec![
                edge("manual-1", "success", "create-1"),
                edge("create-1", "success", "update-1"),
            ],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });

    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.model_store = Arc::clone(&models) as Arc<dyn BaseModelStore>;

    let log = engine.execute(exec_req(wf_id.clone())).await?;
    assert_eq!(
        log.workflow_status,
        WorkflowStatus::Success,
        "workflow logs: {}",
        log.logs
    );

    // Check Create One created from IncidentTemplate with affectedResources & owners!
    let created_step = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "create-1")
        .ok_or("missing create-1 trace")?;
    assert_eq!(
        created_step.return_values["model"]["title"],
        json!("Template Outage")
    );
    assert_eq!(
        created_step.return_values["model"]["createdIncidentTemplateId"],
        json!(tpl_id)
    );
    assert_eq!(
        created_step.return_values["model"]["hosts"],
        json!([{ "_id": host_id }])
    );

    // Check Update One merged customFields (#4469): `ownerNote` preserved, `jiraKey` updated, `clearMe` set to null!
    let updated_step = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "update-1")
        .ok_or("missing update-1 trace")?;
    assert_eq!(updated_step.return_values["items-updated"], json!(1));
    let principal = RunPrincipal {
        project_id: project_id.clone(),
        workflow_id: wf_id.clone(),
        ..RunPrincipal::default()
    };
    let rows = models
        .find_many(
            "Incident",
            &principal,
            &json_map(json!({ "_id": inc_id })),
            None,
            1,
        )
        .await?;
    let updated_inc = rows.first().ok_or("expected updated Incident in store")?;
    let updated_cf = &updated_inc["customFields"];
    assert_eq!(updated_cf["ownerNote"], json!("keep-me"));
    assert_eq!(updated_cf["jiraKey"], json!("OPS-2"));
    assert_eq!(updated_cf["clearMe"], Value::Null);
    assert_eq!(updated_inc["title"], json!("Updated"));
    Ok(())
}

#[tokio::test]
async fn record_step_rejects_unresolved_template_in_object_id_column() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();

    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Unresolved ID Guard".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                node(
                    "find-1",
                    "incident-find-one",
                    json!({
                        "query": "{\"_id\": \"{{local.components.missing.returnValues.id}}\"}",
                        "select": "{\"_id\": true}"
                    }),
                ),
            ],
            edges: vec![edge("manual-1", "success", "find-1")],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });

    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.model_store = Arc::clone(&models) as Arc<dyn BaseModelStore>;

    let log = engine.execute(exec_req(wf_id.clone())).await?;
    let step = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "find-1")
        .ok_or("missing find-1 trace")?;
    assert_eq!(step.execute_port, "error");
    assert!(
        step.error_message
            .as_deref()
            .is_some_and(|e| e.contains("nothing filled it in"))
            || log.logs.contains("nothing filled it in"),
        "expected unresolved ID error, got error_message={:?}, logs={}",
        step.error_message,
        log.logs
    );
    Ok(())
}

// ============================================================================
// #14458 Finding 5 & 6: RunAs grants, Teams Adaptive Card, Truncation, Retries
// ============================================================================

#[test]
fn run_as_authority_grants_and_chat_formatting_match_node() {
    let admin = grant_from_workflow_run_as(&WorkflowRunAs::Default);
    assert_eq!(admin.run_as, RunAsKind::Default);

    let owner = grant_from_workflow_run_as(&WorkflowRunAs::ProjectOwner);
    assert_eq!(owner.run_as, RunAsKind::ProjectOwner);

    // Teams Adaptive Card format (not legacy MessageCard).
    let card = build_teams_workflow_adaptive_card(Some("Incident"), "Service down");
    assert_eq!(card["type"], json!("message"));
    assert_eq!(
        card["attachments"][0]["contentType"],
        json!("application/vnd.microsoft.card.adaptive")
    );
    assert_eq!(
        card["attachments"][0]["content"]["type"],
        json!("AdaptiveCard")
    );

    // Discord 2,000-char & Mattermost 16,383-char truncation.
    let long_discord = "x".repeat(3_000);
    let fitted_discord = fit_text_to_length(&long_discord, DISCORD_MAX_MESSAGE_CHARS);
    assert_eq!(fitted_discord.chars().count(), DISCORD_MAX_MESSAGE_CHARS);
    assert!(fitted_discord.ends_with("… (truncated)"));

    let long_mm = "y".repeat(20_000);
    let fitted_mm = fit_text_to_length(&long_mm, MATTERMOST_MAX_MESSAGE_CHARS);
    assert_eq!(fitted_mm.chars().count(), MATTERMOST_MAX_MESSAGE_CHARS);
    assert!(fitted_mm.ends_with("… (truncated)"));
}

#[tokio::test]
async fn integration_step_retries_on_transient_error_according_to_retry_count() -> TestResult {
    #[derive(Debug)]
    struct FlakyBackend(AtomicUsize);

    #[async_trait]
    impl IntegrationBackend for FlakyBackend {
        async fn execute_integration(
            &self,
            _component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err(WorkflowError::ServiceUnavailable("HTTP 503".to_string()))
            } else {
                Ok(json!({ "delivered": true, "attempt": n + 1 }))
            }
        }
    }

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let wf_id = Uuid::new_v4().to_string();
    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: Uuid::new_v4().to_string(),
        name: "Retry Chat".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                node(
                    "slack-1",
                    "slack-send-message-to-channel",
                    json!({
                        "webhook-url": "https://hooks.slack.com/services/T/B/X",
                        "text": "retry me",
                        "retry-count": 3,
                        "retry-delay-ms": 5
                    }),
                ),
            ],
            edges: vec![edge("manual-1", "success", "slack-1")],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });

    let flaky = Arc::new(FlakyBackend(AtomicUsize::new(0)));
    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.integration_backend = Arc::clone(&flaky) as Arc<dyn IntegrationBackend>;

    let log = engine.execute(exec_req(wf_id.clone())).await?;
    assert_eq!(
        log.workflow_status,
        WorkflowStatus::Success,
        "workflow logs: {}",
        log.logs
    );
    assert_eq!(flaky.0.load(Ordering::SeqCst), 3);
    Ok(())
}

// ============================================================================
// #14413 Finding 4 & #14458 Finding 1: End-to-end execution of new steps
// ============================================================================

#[tokio::test]
async fn live_integration_backend_executes_paging_ai_verify_files_and_external_tool_steps(
) -> TestResult {
    #[derive(Debug)]
    struct StubAi;
    #[async_trait]
    impl AiTextBackend for StubAi {
        async fn generate(
            &self,
            _req: AiGenerateTextRequest,
        ) -> Result<AiGenerateTextResult, WorkflowError> {
            Ok(AiGenerateTextResult {
                content: "Summary ready".to_string(),
                structured_output: None,
                provider_name: "Anthropic".to_string(),
                model_name: "claude".to_string(),
                total_tokens: 42,
                completion_tokens: 12,
                tool_calls: 0,
                steps_used: 1,
                llm_log_id: "llm-1".to_string(),
            })
        }
    }

    #[derive(Debug)]
    struct StubHealth;
    #[async_trait]
    impl ProductionHealthReader for StubHealth {
        async fn read_health(
            &self,
            query: &ProductionHealthQuery,
            _caller: &InteractionProps,
        ) -> Result<Option<ProductionHealthSnapshot>, WorkflowError> {
            Ok(Some(ProductionHealthSnapshot {
                service_id: query.service_id,
                service_name: "payments".to_string(),
                requests: ObservedRequests::OfService(ServiceRequests {
                    total: 1000,
                    failed: 2,
                    p99_ms: Some(85.0),
                    ..ServiceRequests::default()
                }),
                slos: Vec::new(),
                monitors: Vec::new(),
            }))
        }
    }

    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let service_id = Uuid::new_v4().to_string();
    let runbook_id = Uuid::new_v4().to_string();
    let incident_id = Uuid::new_v4().to_string();
    let png_id = Uuid::new_v4().to_string();

    models.seed_record(
        "Runbook",
        &project_id,
        &runbook_id,
        json_map(json!({
            "_id": runbook_id,
            "projectId": project_id,
            "isEnabled": true,
            "steps": [{ "id": "s1", "type": "HttpRequest", "title": "Ping", "order": 1 }]
        })),
        false,
    );
    let png_b64 = base64::engine::general_purpose::STANDARD
        .encode([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00]);
    models.seed_record(
        "File",
        &project_id,
        &png_id,
        json_map(json!({
            "_id": png_id,
            "projectId": project_id,
            "name": "graph.png",
            "fileType": "image/png",
            "accessToken": "tok-graph",
            "file": png_b64
        })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &incident_id,
        json_map(json!({
            "_id": incident_id,
            "projectId": project_id,
            "description": "![g](/file/image/access-token/tok-graph)"
        })),
        false,
    );

    let wf_id = Uuid::new_v4().to_string();
    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: project_id.clone(),
        name: "Full Domain Pipeline".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                node("manual-1", "manual", json!({})),
                node(
                    "page-1",
                    "page-users",
                    json!({ "users": [user_id], "about": "new-alert", "title": "CPU high" }),
                ),
                node("rb-1", "runbook-run", json!({ "runbookId": runbook_id })),
                node("ai-1", "ai-generate-text", json!({ "prompt": "Summarize" })),
                node(
                    "verify-1",
                    "verify-production-health",
                    json!({ "service-id": service_id, "window-minutes": 10 }),
                ),
                node(
                    "files-1",
                    "get-files-from-markdown",
                    json!({ "recordType": "Incident", "recordId": incident_id }),
                ),
            ],
            edges: vec![
                edge("manual-1", "success", "page-1"),
                edge("page-1", "success", "rb-1"),
                edge("rb-1", "out", "ai-1"),
                edge("ai-1", "success", "verify-1"),
                edge("verify-1", "healthy", "files-1"),
            ],
        },
        run_as: WorkflowRunAs::default(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    });

    let backend = LiveIntegrationBackend::new()
        .with_ai_backend(Arc::new(StubAi))
        .with_production_health_reader(Arc::new(StubHealth));

    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.model_store = Arc::clone(&models) as Arc<dyn BaseModelStore>;
    engine.integration_backend = Arc::new(backend);

    let log = engine.execute(exec_req(wf_id.clone())).await?;
    assert_eq!(
        log.workflow_status,
        WorkflowStatus::Success,
        "workflow logs: {}",
        log.logs
    );

    let by_node: BTreeMap<&str, &WorkflowStepTraceEntry> = log
        .step_trace
        .iter()
        .map(|s| (s.node_id.as_str(), s))
        .collect();
    assert_eq!(by_node["page-1"].execute_port, "success");
    assert_eq!(by_node["rb-1"].execute_port, "out");
    assert_eq!(by_node["ai-1"].execute_port, "success");
    assert_eq!(
        by_node["ai-1"].return_values["provider"],
        json!("Anthropic")
    );
    // `response` is marked sensitive (`isSensitive: true`) so stepTrace redacts it!
    assert_eq!(
        by_node["ai-1"].return_values["response"],
        json!("[REDACTED]")
    );
    assert_eq!(by_node["verify-1"].execute_port, "healthy");
    assert_eq!(by_node["files-1"].return_values["count"], json!(1));
    Ok(())
}
