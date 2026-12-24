//! The approval inbox's runbook steps, workflow approvals (#14411) and public notes, decided
//! through their own engines: a runbook step waiting for approval is approved and its run queued
//! to go on, a workflow's Request Approval step is approved and its run queued to resume on its
//! Approved port, and a public note is published by its last approver. Another project's runs
//! are not this project's.

mod as_on_its_page;
mod presses_in_chats;
mod workflow_requests;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::closed_loop::{build_closed_loop_router, ClosedLoopState};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::{AIBillingService, AlwaysSucceedCharger};
use ou_ai::llm::LLMClient;
use ou_ai::store::pg::PgAiStore;
use ou_ai::unified_approval::{build_unified_approval_router, UnifiedApprovalState};
use ou_ai::usage::AiUsage;
use ou_ai::{AiState, LLMProviderConfig, LlmType, PgAiPipelinesStore};
use ou_app::approval_inbox::{approval_inbox_state, ApprovalInboxParts};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    RecordingAuditEmitter, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_model_hooks::{register_model_hooks, DashboardUrl, ModelHookDeps};
use ou_runbook::{
    InMemoryRunbookQueue, PgRunbookStore, RunbookExecutionEngine, RunbookExecutionStatus,
    RunbookStepExecutionStatus,
};
use ou_testkit::TestPgDatabase;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use ou_workers::ExecutorDeps;
use ou_workflow::{
    ApprovalRecord, ApprovalStatus, ApprovalStore, InMemoryApprovalStorage, InMemoryWorkflowQueue,
    PgWorkflowStore, WorkflowEngine,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::TestResult;

const SECRET: &str = "approval-inbox-secret";

struct Inbox {
    _db: TestPgDatabase,
    pool: PgPool,
    auth: Arc<InMemoryAuthResolver>,
    service: Arc<PgService>,
    /// What the audit log is told.
    audit: Arc<RecordingAuditEmitter>,
    /// The inbox's routes, and the overview of OneUptime AI over the same inbox.
    app: Router,
    project: Uuid,
    owner: Uuid,
    second_owner: Uuid,
    third_owner: Uuid,
    token: String,
    second_token: String,
    third_token: String,
    viewer_token: String,
    runbook_store: Arc<PgRunbookStore>,
    runbook_queue: Arc<InMemoryRunbookQueue>,
    workflow_engine: Arc<WorkflowEngine>,
    workflow_queue: Arc<InMemoryWorkflowQueue>,
}

impl Inbox {
    async fn call_as(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("tenantid", self.project.to_string())
            .header("authorization", format!("Bearer {token}"));
        let body_bytes = match body {
            Some(v) => {
                req = req.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let response = self.app.clone().oneshot(req.body(body_bytes)?).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        self.call_as(Method::POST, path, &self.token, Some(body))
            .await
    }

    async fn post_as(
        &self,
        token: &str,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        self.call_as(Method::POST, path, token, Some(body)).await
    }

    async fn get_as(
        &self,
        token: &str,
        path: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        self.call_as(Method::GET, path, token, None).await
    }

    /// Whose doing each step of `run` that went on is in the audit log: the person, and the
    /// step's status before and after.
    fn steps_in_audit_log(&self, run: Uuid) -> Vec<(Option<String>, Value, Value)> {
        let status = |row: &Map<String, Value>| row["stepExecutions"][0]["status"].clone();
        let run = run.to_string();
        let entries = self.audit.updates().into_iter();
        entries
            .filter(|entry| {
                entry.event.table_name == "RunbookExecution" && entry.event.record_id == run
            })
            .map(|entry| {
                (
                    entry.event.user_id,
                    status(&entry.before),
                    status(&entry.after),
                )
            })
            .collect()
    }
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Inbox', $2)"#,
    )
    .bind(project)
    .bind(format!("inbox-{project}"))
    .execute(pool)
    .await?;
    Ok(project)
}

/// A run of a runbook whose Bash step waits for approval before it runs.
async fn seed_waiting_run(
    pool: &PgPool,
    project: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let steps = json!([{
        "id": "scale",
        "type": "Bash",
        "title": "Scale deployment",
        "order": 1,
        "requireApprovalBeforeRunning": true,
        "config": { "script": "kubectl scale deploy/checkout --replicas=6" }
    }]);
    let runbook = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "isEnabled", "isWebhookEnabled", "steps")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Scale checkout', $3, TRUE, FALSE, $4)"#,
    )
    .bind(runbook)
    .bind(project)
    .bind(format!("scale-{}", runbook.simple()))
    .bind(&steps)
    .execute(pool)
    .await?;
    let run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunbookExecution" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "runbookId", "runbookNameSnapshot", "status", "triggerType",
               "stepExecutions")
           VALUES ($1, NOW(), NOW(), 3, $2, $3, 'Scale checkout', 'WaitingForManualStep',
               'Manual', $4)"#,
    )
    .bind(run)
    .bind(project)
    .bind(runbook)
    .bind(json!([{ "step": steps[0], "status": "WaitingForUser" }]))
    .execute(pool)
    .await?;
    Ok(run)
}

/// What the step `node_id` of a run of `workflow` asks people to approve.
fn workflow_request(
    project: Uuid,
    workflow: Uuid,
    node_id: &str,
) -> Result<ApprovalRecord, serde_json::Error> {
    let now = Utc::now();
    let log = "8d1f6a52-0d7e-4c55-9a3b-5f2f3f1c2b11";
    serde_json::from_value(json!({
        "approvalId": format!("{log}:{node_id}"),
        "projectId": project.to_string(),
        "workflowId": workflow.to_string(),
        "workflowName": "Deploy",
        "workflowLogId": log,
        "nodeId": node_id,
        "title": "Deploy 1.5 to production",
        "summary": "Roll out 1.5",
        "riskLevel": "High",
        "status": "Pending",
        "requiredApprovals": 1,
        "receivedApprovals": 0,
        "approverUserIds": [],
        "enforceSeparationOfDuties": false,
        "planFingerprint": "f234cfcaec21f161",
        "createdAt": now.to_rfc3339(),
        "expiresAt": (now + Duration::hours(1)).to_rfc3339(),
        "revision": 1
    }))
}

/// The overview of OneUptime AI over `approvals`, the inbox's own state.
fn overview(
    ai: Arc<AiState>,
    approvals: Arc<UnifiedApprovalState>,
    auth: Arc<InMemoryAuthResolver>,
    pool: &PgPool,
    service: &Arc<PgService>,
) -> Router {
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(service)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let code = CodeTaskApiState::new(
        auth,
        Arc::clone(service),
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    );
    build_closed_loop_router(Arc::new(ClosedLoopState::new(
        ai,
        approvals,
        Arc::new(code),
        Arc::clone(service),
        Arc::new(LocalCacheBackend::new(100)),
    )))
}

/// The service the Dashboard writes through, over `pool`, whose changes `audit` is told, and what
/// takes the approval of its public notes.
fn service_with_note_approvals(
    pool: &PgPool,
    audit: Arc<RecordingAuditEmitter>,
) -> Result<(Arc<PgService>, Arc<ScheduleChangeTeller>), Box<dyn std::error::Error + Send + Sync>> {
    let relay = ScheduleChangeTellerRelay::default();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_schedule_change_teller(relay.clone()),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            audit_emitter: Some(audit),
            ..PgServiceConfig::default()
        },
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let teller = Arc::new(ScheduleChangeTeller::new(
        pool.clone(),
        UserNotificationService::new(ChannelDispatcher::from_executor_deps(&deps)),
        Semaphore::in_process(),
        PolicyChannels {
            service: Arc::clone(&service),
            workspaces: Arc::new(WorkspaceMessagingRelay::new()),
            dashboard_url: DashboardUrl::new(true, "oneuptime.example"),
        },
    ));
    if !relay.fill(Arc::clone(&teller)) {
        return Err("the hooks have what tells people already".into());
    }
    Ok((service, teller))
}

async fn inbox() -> Result<Option<Inbox>, Box<dyn std::error::Error + Send + Sync>> {
    inbox_with_products("").await
}

/// The inbox of a server started with `products` as its `SERVER_PRODUCTS`.
async fn inbox_with_products(
    products: &str,
) -> Result<Option<Inbox>, Box<dyn std::error::Error + Send + Sync>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool).await?;
    let owner = Uuid::new_v4();
    let second_owner = Uuid::new_v4();
    let third_owner = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    for (uid, tag) in [
        (owner, "owner"),
        (second_owner, "second-owner"),
        (third_owner, "third-owner"),
        (viewer, "viewer"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#,
        )
        .bind(uid)
        .bind(format!("{tag}-{uid}@example.test"))
        .execute(&pool)
        .await?;
    }

    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (uid, role) in [
        (owner, "ProjectOwner"),
        (second_owner, "ProjectOwner"),
        (third_owner, "ProjectOwner"),
        (viewer, "SecurityViewer"),
    ] {
        auth.set_user_global_permissions(
            uid.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            uid.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(role)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    let sign = |uid: Uuid| -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        Ok(auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })?)
    };
    let token = sign(owner)?;
    let second_token = sign(second_owner)?;
    let third_token = sign(third_owner)?;
    let viewer_token = sign(viewer)?;

    let audit = Arc::new(RecordingAuditEmitter::default());
    let (service, note_approvals) = service_with_note_approvals(&pool, audit.clone())?;
    let runbook_store = Arc::new(PgRunbookStore::new(pool.clone()));
    let (engine, runbook_queue) = RunbookExecutionEngine::in_memory();
    let runbook_engine = Arc::new(engine.with_pg_store(Arc::clone(&runbook_store)));
    let workflow_queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut workflow = WorkflowEngine::in_memory(
        Arc::new(PgWorkflowStore::new(
            pool.clone(),
            Arc::clone(&service),
            SECRET,
            None,
        )),
        Arc::clone(&workflow_queue) as Arc<dyn ou_workflow::WorkflowQueue>,
    );
    workflow.approval_store = Arc::new(ApprovalStore::new(Arc::new(
        InMemoryApprovalStorage::default(),
    )));
    let workflow_engine = Arc::new(workflow);

    let ai_billing = Arc::new(AIBillingService::new(
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(AlwaysSucceedCharger),
    ));
    let ai = Arc::new(
        AiState::with_pipeline_store(
            LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: None,
                base_url: None,
                model_name: None,
                is_global_provider: true,
                request_timeout_in_seconds: None,
                azure_api_version: None,
            },
            ai_billing,
            Arc::new(LLMClient::new()),
            Arc::new(PgAiPipelinesStore::new(pool.clone())),
        )
        .with_auth_resolver(auth.clone()),
    );
    let state = Arc::new(approval_inbox_state(
        Arc::clone(&ai),
        ApprovalInboxParts {
            service: Arc::clone(&service),
            pool: pool.clone(),
            runbook_store: Arc::clone(&runbook_store),
            runbook_engine,
            workflow_engine: Arc::clone(&workflow_engine),
            public_note_asks: note_approvals.public_note_asks().clone(),
            products: ServerProducts::new(Arc::clone(&service), products, false),
            workspace_messaging: Arc::new(WorkspaceMessagingRelay::new()),
            dashboard_url: Some("https://oneuptime.example".to_string()),
            product_name: None,
        },
    ));
    let app = build_unified_approval_router(Arc::clone(&state)).merge(overview(
        ai,
        state,
        auth.clone(),
        &pool,
        &service,
    ));
    Ok(Some(Inbox {
        _db: db,
        pool,
        auth,
        service,
        audit,
        app,
        project,
        owner,
        second_owner,
        third_owner,
        token,
        second_token,
        third_token,
        viewer_token,
        runbook_store,
        runbook_queue,
        workflow_engine,
        workflow_queue,
    }))
}

fn item<'a>(listing: &'a Value, source_record_id: &str) -> Option<&'a Value> {
    listing["items"]
        .as_array()?
        .iter()
        .find(|item| item["sourceRecordId"] == json!(source_record_id))
}

#[tokio::test]
async fn a_runbook_step_waiting_for_approval_is_approved_and_its_run_goes_on() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let run = seed_waiting_run(&inbox.pool, inbox.project).await?;
    let other_project = seed_project(&inbox.pool).await?;
    let theirs = seed_waiting_run(&inbox.pool, other_project).await?;
    let source_record_id = format!("{run}:scale");

    let (status, listing) = inbox.post("/api/unified-approval/list", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let waiting = item(&listing, &source_record_id).ok_or("the step is listed")?;
    assert_eq!(waiting["engine"], json!("RunbookStep"));
    assert_eq!(waiting["title"], json!("Scale checkout: Scale deployment"));
    assert_eq!(waiting["riskLevel"], json!("High"));
    assert_eq!(
        waiting["actionPreview"],
        json!("Waiting for approval before running Bash step \"Scale deployment\".")
    );
    assert_eq!(waiting["metadata"]["waitKind"], json!("ApprovalToRun"));
    assert_eq!(waiting["canCurrentUserApprove"], json!(true));
    let runbook = waiting["metadata"]["runbookId"]
        .as_str()
        .ok_or("its runbook")?;
    assert_eq!(
        waiting["deepLinkPath"],
        json!(format!(
            "/dashboard/{}/runbooks/{runbook}/executions/{run}",
            inbox.project
        ))
    );
    assert!(item(&listing, &format!("{theirs}:scale")).is_none());

    let (status, decided) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({
                "engine": "RunbookStep",
                "sourceRecordId": source_record_id,
                "action": "Approve",
                "planFingerprint": waiting["planFingerprint"]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], json!("Approved"));
    assert_eq!(
        decided["message"],
        json!("Runbook step approved and execution resumed.")
    );
    let after = inbox
        .runbook_store
        .get_execution(run)
        .await?
        .ok_or("the run is kept")?;
    assert_eq!(after.status, RunbookExecutionStatus::Scheduled);
    let step = after.step_executions.first().ok_or("its step")?;
    assert_eq!(step.status, RunbookStepExecutionStatus::Pending);
    assert_eq!(step.approved_by_user_id, Some(inbox.owner));
    let queued = inbox.runbook_queue.snapshot();
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued.first().map(|job| job.runbook_execution_id),
        Some(run)
    );
    let by_owner = Some(inbox.owner.to_string());
    assert_eq!(
        inbox.steps_in_audit_log(run),
        [(by_owner, json!("WaitingForUser"), json!("Pending"))]
    );

    // Decided, it leaves the inbox; another project's run is not found in this one.
    let (_, listing) = inbox.post("/api/unified-approval/list", json!({})).await?;
    assert!(item(&listing, &source_record_id).is_none());
    let (status, refused) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({ "engine": "RunbookStep", "sourceRecordId": format!("{theirs}:scale"), "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    assert!(inbox.steps_in_audit_log(theirs).is_empty());
    let untouched = inbox
        .runbook_store
        .get_execution(theirs)
        .await?
        .ok_or("their run is kept")?;
    assert_eq!(
        untouched.status,
        RunbookExecutionStatus::WaitingForManualStep
    );
    Ok(())
}

#[tokio::test]
async fn a_skipped_runbook_step_is_skipped() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let run = seed_waiting_run(&inbox.pool, inbox.project).await?;
    let (status, decided) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({ "engine": "RunbookStep", "sourceRecordId": format!("{run}:scale"), "action": "Dismiss", "planFingerprint": "0000000000000000" }),
        )
        .await?;
    // What was shown must be what is decided.
    assert_eq!(status, StatusCode::BAD_REQUEST, "{decided}");
    let (status, decided) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({ "engine": "RunbookStep", "sourceRecordId": format!("{run}:scale"), "action": "Dismiss", "reason": "Not now" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], json!("Dismissed"));
    assert_eq!(decided["message"], json!("Runbook step skipped."));
    let after = inbox
        .runbook_store
        .get_execution(run)
        .await?
        .ok_or("the run is kept")?;
    let step = after.step_executions.first().ok_or("its step")?;
    assert_eq!(step.status, RunbookStepExecutionStatus::Skipped);
    assert_eq!(step.note.as_deref(), Some("Not now"));
    // Once, for the decision that was taken.
    let by_owner = Some(inbox.owner.to_string());
    assert_eq!(
        inbox.steps_in_audit_log(run),
        [(by_owner, json!("WaitingForUser"), json!("Skipped"))]
    );
    Ok(())
}

/// A run that waits at the second of two steps that were saved with the same ID, or with none: the
/// inbox names the step by the ID the run knows it by.
#[tokio::test]
async fn a_waiting_runbook_step_is_decided_by_an_id_of_its_own() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    for (saved, shown) in [(Some("check"), "check-2"), (None, "step-2")] {
        let run = seed_waiting_run(&inbox.pool, inbox.project).await?;
        let step = |title: &str, status: &str| json!({ "status": status, "step": { "id": saved, "type": "Manual", "title": title } });
        sqlx::query(r#"UPDATE "RunbookExecution" SET "stepExecutions" = $2 WHERE "_id" = $1"#)
            .bind(run)
            .bind(json!([
                step("Check", "Completed"),
                step("Confirm", "WaitingForUser")
            ]))
            .execute(&inbox.pool)
            .await?;

        let (_, listing) = inbox.post("/api/unified-approval/list", json!({})).await?;
        let source_record_id = format!("{run}:{shown}");
        let waiting = item(&listing, &source_record_id).ok_or("the step is listed")?;
        assert_eq!(waiting["title"], json!("Scale checkout: Confirm"));
        let decision = json!({
            "engine": "RunbookStep", "sourceRecordId": source_record_id, "action": "Approve",
            "planFingerprint": waiting["planFingerprint"],
        });
        let (status, decided) = inbox.post("/api/unified-approval/decide", decision).await?;
        assert_eq!(status, StatusCode::OK, "{decided}");
        let after = inbox.runbook_store.get_execution(run).await?;
        let after = after.ok_or("the run is kept")?;
        assert_eq!(after.status, RunbookExecutionStatus::Scheduled);
        let confirmed = &after.step_executions[1];
        assert_eq!(confirmed.status, RunbookStepExecutionStatus::Completed);
        assert_eq!(confirmed.completed_by_user_id, Some(inbox.owner));
    }
    Ok(())
}

#[tokio::test]
async fn a_workflow_approval_is_approved_and_its_run_resumes() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let workflow = inbox.workflow("Deploy", "Default", None).await?;
    let request = workflow_request(inbox.project, workflow, "approve-deploy")?;
    inbox
        .workflow_engine
        .approval_store
        .create(&request)
        .await?;
    let theirs = workflow_request(Uuid::new_v4(), Uuid::new_v4(), "their-step")?;
    inbox.workflow_engine.approval_store.create(&theirs).await?;

    let (status, listing) = inbox.post("/api/unified-approval/list", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let waiting = item(&listing, &request.approval_id).ok_or("the request is listed")?;
    assert_eq!(waiting["engine"], json!("Workflow"));
    assert_eq!(waiting["title"], json!("Deploy 1.5 to production"));
    assert_eq!(waiting["subjectName"], json!("Deploy"));
    assert_eq!(waiting["canCurrentUserApprove"], json!(true));
    assert!(item(&listing, &theirs.approval_id).is_none());

    let (status, decided) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({
                "engine": "Workflow",
                "sourceRecordId": request.approval_id,
                "action": "Approve",
                "planFingerprint": "f234cfcaec21f161"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], json!("Approved"));
    assert_eq!(
        decided["message"],
        json!("Workflow approval granted and run resumed on Approved port.")
    );
    assert_eq!(decided["engineResult"]["nodeId"], json!("approve-deploy"));
    let kept = inbox
        .workflow_engine
        .approval_store
        .get(&inbox.project.to_string(), &request.approval_id)
        .await?
        .ok_or("the request is kept")?;
    assert_eq!(kept.status, ApprovalStatus::Approved);
    assert_eq!(kept.approver_user_ids, vec![inbox.owner.to_string()]);
    let resumed = inbox.workflow_queue.queued_jobs();
    assert_eq!(resumed.len(), 1);
    assert_eq!(
        resumed
            .first()
            .and_then(|job| job.request.workflow_log_id.clone()),
        Some(request.workflow_log_id.clone())
    );

    let (status, refused) = inbox
        .post(
            "/api/unified-approval/decide",
            json!({ "engine": "Workflow", "sourceRecordId": theirs.approval_id, "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    Ok(())
}

#[tokio::test]
async fn full_inbox_reports_zero_degraded_engines_and_decides_security_playbooks() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let (status, pending) = inbox
        .get_as(&inbox.token, "/api/unified-approval/pending")
        .await?;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert_eq!(
        pending["degradedEngines"],
        json!([]),
        "all 6 engines must be live with zero degradedEngines: {pending}"
    );

    // Seed SecurityCase + SecurityPlaybook + two waiting SecurityPlaybookRun rows.
    let status_id = Uuid::new_v4();
    let prio_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let playbook_id = Uuid::new_v4();
    let run_approve = Uuid::new_v4();
    let run_reject = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1)"#,
    )
    .bind(status_id)
    .bind(inbox.project)
    .bind(format!("open-{status_id}"))
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'High', $3, '#dc2626', 1)"#,
    )
    .bind(prio_id)
    .bind(inbox.project)
    .bind(format!("high-{prio_id}"))
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "securityCaseStatusId", "securityCasePriorityId")
           VALUES ($1, 1, $2, 'Suspicious login burst', $3, $4)"#,
    )
    .bind(case_id)
    .bind(inbox.project)
    .bind(status_id)
    .bind(prio_id)
    .execute(&inbox.pool)
    .await?;
    let steps = json!([{
        "id": "contain-1",
        "action": "Block Address",
        "title": "Block attacker IP",
        "requireApproval": true,
        "config": {}
    }]);
    let step_results = json!([{
        "stepId": "contain-1",
        "action": "Block Address",
        "status": "Waiting for Approval",
        "targets": [
            { "type": "ip", "value": "198.51.100.42", "state": "Proposed" }
        ]
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" ("_id", version, "projectId", name, "isEnabled", trigger, steps)
           VALUES ($1, 1, $2, 'Contain External IP', TRUE, 'Manual', $3)"#,
    )
    .bind(playbook_id)
    .bind(inbox.project)
    .bind(&steps)
    .execute(&inbox.pool)
    .await?;
    for run_id in [run_approve, run_reject] {
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun"
               ("_id", version, "projectId", "securityPlaybookId", "securityCaseId",
                "playbookName", status, "currentStepIndex", steps, "stepResults",
                "triggeredByUserId", "startedAt")
               VALUES ($1, 1, $2, $3, $4, 'Contain External IP', 'Waiting for Approval',
                       0, $5, $6, $7, NOW())"#,
        )
        .bind(run_id)
        .bind(inbox.project)
        .bind(playbook_id)
        .bind(case_id)
        .bind(&steps)
        .bind(&step_results)
        .bind(inbox.owner)
        .execute(&inbox.pool)
        .await?;
    }

    // List pending via GET /api/unified-approval/pending as second_owner.
    let (status, listing) = inbox
        .get_as(&inbox.second_token, "/api/unified-approval/pending")
        .await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["degradedEngines"], json!([]));
    let waiting = item(&listing, &run_approve.to_string())
        .ok_or("SecurityPlaybookRun waiting item must appear in pending list")?;
    assert_eq!(waiting["engine"], json!("SecurityPlaybook"));
    assert_eq!(waiting["riskLevel"], json!("Critical"));
    assert_eq!(
        waiting["title"],
        json!("Contain External IP: Block attacker IP")
    );
    assert_eq!(
        waiting["deepLinkPath"],
        json!(format!(
            "/dashboard/{}/security-events/cases/{case_id}/playbook-runs",
            inbox.project
        ))
    );
    assert_eq!(waiting["canCurrentUserApprove"], json!(true));
    let fingerprint = waiting["planFingerprint"]
        .as_str()
        .ok_or("targetsDigest planFingerprint must be set")?
        .to_string();

    // Separation of duties: initiator (`owner`) cannot self-approve.
    let (status, self_err) = inbox
        .post_as(
            &inbox.token,
            "/api/unified-approval/decide",
            json!({
                "engine": "SecurityPlaybook",
                "sourceRecordId": run_approve.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{self_err}");

    // RBAC: ProjectMember (read-only) sees the item with canCurrentUserApprove=false,
    // and cannot approve it.
    let (status, member_list) = inbox
        .get_as(
            &inbox.viewer_token,
            "/api/unified-approval/pending?engines=SecurityPlaybook",
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{member_list}");
    let member_items = member_list["items"].as_array().ok_or("items array")?;
    let member_item = member_items
        .iter()
        .find(|i| i["sourceRecordId"] == json!(run_approve.to_string()))
        .ok_or("ProjectMember should see waiting playbook run")?;
    assert_eq!(member_item["canCurrentUserApprove"], json!(false));

    let (status, rbac_err) = inbox
        .post_as(
            &inbox.viewer_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "SecurityPlaybook",
                "sourceRecordId": run_approve.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{rbac_err}");
    assert_eq!(
        rbac_err["message"],
        json!("Approving or rejecting a playbook step takes a role that can run playbooks.")
    );

    // Stale fingerprint is refused.
    let (status, fp_err) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "SecurityPlaybook",
                "sourceRecordId": run_approve.to_string(),
                "action": "Approve",
                "planFingerprint": "wrong-fingerprint",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{fp_err}");

    // Second owner approves with exact fingerprint -> run transitions to Queued!
    let (status, approved) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "SecurityPlaybook",
                "sourceRecordId": run_approve.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
                "reason": "Verified malicious IP",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], json!("Approved"));
    assert_eq!(
        approved["message"],
        json!("Security playbook step approved and queued to execute.")
    );
    let run_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run_approve)
            .fetch_one(&inbox.pool)
            .await?;
    assert_eq!(run_status, "Queued");

    // Second owner dismisses/rejects the second run -> Cancelled!
    let (status, dismissed) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "SecurityPlaybook",
                "sourceRecordId": run_reject.to_string(),
                "action": "Dismiss",
                "reason": "False positive",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{dismissed}");
    assert_eq!(dismissed["status"], json!("Dismissed"));
    let rejected_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run_reject)
            .fetch_one(&inbox.pool)
            .await?;
    assert_eq!(rejected_status, "Cancelled");
    Ok(())
}

impl Inbox {
    /// The project asks for its public notes to be approved: an incident's by the second owner
    /// and then the third, a maintenance event's by the second. It has one of each record, and
    /// both have the ID this answers.
    async fn ask_for_note_approvals(
        &self,
    ) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
        let [state, record, team] = [(); 3].map(|()| Uuid::new_v4());
        let project = self.project;
        let sql = format!(
            r##"UPDATE "Project" SET "requireApprovalForIncidentPublicNotes" = TRUE,
                    "requireApprovalForScheduledMaintenancePublicNotes" = TRUE;
                INSERT INTO "Team" ("_id", version, "projectId", name, slug)
                VALUES ('{team}', 1, '{project}', 'Owners', 'owners');
                INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                SELECT 1, '{project}', '{team}', "_id", TRUE FROM "User";
                INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
                VALUES ('{state}', 1, '{project}', 'Investigating', 'investigating', '#dc2626', 1, TRUE);
                INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
                VALUES ('{state}', 1, '{project}', 'SEV1', 'sev1', '#dc2626', 1);
                INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId",
                    "incidentSeverityId", "declaredAt")
                VALUES ('{record}', 1, '{project}', 'API Latency', 'api-latency', '{state}', '{state}', NOW());
                INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order",
                    "isScheduledState")
                VALUES ('{state}', 1, '{project}', 'Scheduled', 'scheduled', '#3b82f6', 1, TRUE);
                INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug,
                    "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
                VALUES ('{record}', 1, '{project}', 'DB Upgrade', 'db-upgrade', '{state}',
                    NOW() + INTERVAL '1 hour', NOW() + INTERVAL '2 hours');"##
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        for (event_type, name, order, approver) in [
            ("Incident", "Comms Review", 1, self.second_owner),
            ("Incident", "Legal", 2, self.third_owner),
            ("ScheduledMaintenance", "Ops Review", 1, self.second_owner),
        ] {
            let step = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "PublicNoteApprovalStep" ("_id", version, "projectId", "eventType", name, "order")
                   VALUES ($1, 1, $2, $3, $4, $5)"#,
            )
            .bind(step)
            .bind(project)
            .bind(event_type)
            .bind(name)
            .bind(order)
            .execute(&self.pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId")
                   VALUES ($1, $2)"#,
            )
            .bind(step)
            .bind(approver)
            .execute(&self.pool)
            .await?;
        }
        Ok(record)
    }

    /// Adds a public note as the first owner does on its record's page.
    async fn write_note(
        &self,
        table: &str,
        note: Value,
    ) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
        let created = self
            .service
            .create(
                find_table(table).ok_or("no such table")?,
                note.as_object().cloned().ok_or("not a row")?,
                &self.as_owner(),
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.parse()?)
    }

    fn as_owner(&self) -> InteractionProps {
        let project = self.project.to_string();
        let mut props = InteractionProps::for_user(self.owner.to_string(), Some(&project));
        props.user_tenant_access_permission.insert(
            project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// The note `source` as `token` finds it in the inbox, with every engine answering.
    async fn listed_note(
        &self,
        token: &str,
        source: &str,
    ) -> Result<Option<Value>, Box<dyn std::error::Error + Send + Sync>> {
        let path = "/api/unified-approval/list";
        let (status, listed) = self.post_as(token, path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(listed["degradedEngines"], json!([]));
        Ok(item(&listed, source).cloned())
    }

    async fn decide_note(
        &self,
        token: &str,
        source: &str,
        action: &str,
        reason: Option<&str>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        let decision = json!({
            "engine": "PublicNote", "sourceRecordId": source, "action": action, "reason": reason,
        });
        self.post_as(token, "/api/unified-approval/decide", decision)
            .await
    }

    /// The note's text, its edit that waits, whether it is published, and its status.
    async fn kept_note(
        &self,
        table: &str,
        note: Uuid,
    ) -> Result<(String, Option<String>, bool, String), sqlx::Error> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "note", "pendingNote", "isPublished", "approvalStatus" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(note)
        .fetch_one(&self.pool)
        .await
    }
}

#[tokio::test]
async fn public_note_approvals_list_progress_publish_and_reject_through_inbox() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);
    let record = inbox.ask_for_note_approvals().await?;

    // Two people approve an incident's note, in turn. It is held until the second one did.
    let table = "IncidentPublicNote";
    let text = "We are investigating elevated API latency.";
    let note = inbox
        .write_note(
            table,
            json!({ "projectId": inbox.project, "incidentId": record, "note": text }),
        )
        .await?;
    let source = format!("Incident:{note}");
    let waiting = |text: &str, pending: Option<&str>, is_published: bool| {
        let pending = pending.map(String::from);
        let status = "WaitingForApproval".to_string();
        (text.to_string(), pending, is_published, status)
    };
    assert_eq!(
        inbox.kept_note(table, note).await?,
        waiting(text, None, false)
    );
    let listed = inbox.listed_note(&inbox.second_token, &source).await?;
    let listed = listed.ok_or("the note is not in the inbox")?;
    assert_eq!(
        listed["title"],
        "Incident public note (Step 1 of 2: Comms Review)"
    );
    assert_eq!(listed["riskLevel"], "Medium");
    assert_eq!(listed["canCurrentUserApprove"], true);
    let page = format!(
        "/dashboard/{}/incidents/{record}/public-notes",
        inbox.project
    );
    assert_eq!(listed["deepLinkPath"], page);
    // Its writer approves no note of their own, nor whoever is asked after somebody else.
    for token in [&inbox.token, &inbox.third_token] {
        let listed = inbox.listed_note(token, &source).await?;
        let listed = listed.ok_or("the note is not in the inbox")?;
        assert_eq!(listed["canCurrentUserApprove"], false, "{listed}");
        let (status, refused) = inbox.decide_note(token, &source, "Approve", None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }

    // Somebody who may not read incidents finds no note.
    let nobody = &inbox.viewer_token;
    assert_eq!(inbox.listed_note(nobody, &source).await?, None);
    let (status, refused) = inbox.decide_note(nobody, &source, "Approve", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

    let (status, approved) = inbox
        .decide_note(&inbox.second_token, &source, "Approve", Some("LGTM"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "AwaitingSecondApproval");
    assert_eq!(
        approved["message"],
        "Public note step approved. Waiting for the next approval step."
    );
    assert_eq!(
        inbox.kept_note(table, note).await?,
        waiting(text, None, false)
    );
    let listed = inbox.listed_note(&inbox.third_token, &source).await?;
    let listed = listed.ok_or("the note is not in the inbox")?;
    assert_eq!(listed["title"], "Incident public note (Step 2 of 2: Legal)");
    assert_eq!(listed["riskLevel"], "High");
    assert_eq!(listed["canCurrentUserApprove"], true);

    let (status, approved) = inbox
        .decide_note(&inbox.third_token, &source, "Approve", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "Approved");
    assert_eq!(approved["message"], "Public note approved and published.");
    let published = (text.to_string(), None, true, "Approved".to_string());
    assert_eq!(inbox.kept_note(table, note).await?, published);
    assert_eq!(inbox.listed_note(&inbox.token, &source).await?, None);

    // An edit waits beside the text that is published, which stays when the edit is rejected.
    let edited = "We are investigating elevated API latency in Europe.";
    let edit = json!({ "note": edited });
    inbox
        .service
        .update_one_by_id(
            find_table(table).ok_or("no such table")?,
            note,
            edit.as_object().cloned().ok_or("not a row")?,
            None,
            &inbox.as_owner(),
        )
        .await?;
    assert_eq!(
        inbox.kept_note(table, note).await?,
        waiting(text, Some(edited), true)
    );
    let listed = inbox.listed_note(&inbox.second_token, &source).await?;
    let listed = listed.ok_or("the edit is not in the inbox")?;
    assert_eq!(
        listed["title"],
        "Edit to Incident public note (Step 1 of 2: Comms Review)"
    );
    assert_eq!(listed["actionPreview"], edited);
    let (status, refused) = inbox
        .decide_note(&inbox.second_token, &source, "Dismiss", None)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let reason = Some("Name no region");
    let (status, rejected) = inbox
        .decide_note(&inbox.second_token, &source, "Dismiss", reason)
        .await?;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["status"], "Dismissed");
    assert_eq!(rejected["message"], "Public note rejected.");
    let (kept_text, _, is_published, kept_status) = inbox.kept_note(table, note).await?;
    assert_eq!(
        (kept_text.as_str(), is_published, kept_status.as_str()),
        (text, true, "Rejected")
    );

    // One person approves the notes of a maintenance event.
    let table = "ScheduledMaintenancePublicNote";
    let note = json!({
        "projectId": inbox.project, "scheduledMaintenanceId": record,
        "note": "Maintenance will begin shortly.",
    });
    let note = inbox.write_note(table, note).await?;
    let source = format!("ScheduledMaintenance:{note}");
    let listed = inbox.listed_note(&inbox.second_token, &source).await?;
    let listed = listed.ok_or("the note is not in the inbox")?;
    assert_eq!(listed["title"], "Scheduled Maintenance public note");
    assert_eq!(listed["riskLevel"], "High");
    let reason = Some("Needs exact maintenance window timestamp");
    let (status, rejected) = inbox
        .decide_note(&inbox.second_token, &source, "Dismiss", reason)
        .await?;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    let (_, _, is_published, kept_status) = inbox.kept_note(table, note).await?;
    assert_eq!((is_published, kept_status.as_str()), (false, "Rejected"));
    Ok(())
}

#[tokio::test]
async fn a_public_note_is_not_decided_on_while_its_product_is_off() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox_with_products("monitors").await?);
    let record = inbox.ask_for_note_approvals().await?;
    let table = "IncidentPublicNote";
    let text = "We are investigating elevated API latency.";
    let note = json!({ "projectId": inbox.project, "incidentId": record, "note": text });
    let note = inbox.write_note(table, note).await?;
    let (status, refused) = inbox
        .decide_note(
            &inbox.second_token,
            &format!("Incident:{note}"),
            "Approve",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let (_, _, is_published, kept_status) = inbox.kept_note(table, note).await?;
    assert_eq!(
        (is_published, kept_status.as_str()),
        (false, "WaitingForApproval")
    );
    Ok(())
}
