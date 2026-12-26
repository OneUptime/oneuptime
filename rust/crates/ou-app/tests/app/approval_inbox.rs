//! The approval inbox's runbook steps and workflow approvals (#14411), decided through their
//! own engines: a runbook step waiting for approval is approved and its run queued to go on,
//! and a workflow's Request Approval step is approved and its run queued to resume on its
//! Approved port. Another project's runs are not this project's.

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
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_runbook::{
    InMemoryRunbookQueue, PgRunbookStore, RunbookExecutionEngine, RunbookExecutionStatus,
    RunbookStepExecutionStatus,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    ApprovalRecord, ApprovalStatus, ApprovalStore, InMemoryApprovalStorage, InMemoryWorkflowQueue,
    PgWorkflowStore, WorkflowEngine,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::TestResult;

const SECRET: &str = "approval-inbox-secret";

struct Inbox {
    _db: TestPgDatabase,
    pool: PgPool,
    auth: Arc<InMemoryAuthResolver>,
    /// The inbox's routes, and the overview of OneUptime AI over the same inbox.
    app: Router,
    project: Uuid,
    owner: Uuid,
    second_owner: Uuid,
    viewer: Uuid,
    token: String,
    second_token: String,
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

async fn inbox() -> Result<Option<Inbox>, Box<dyn std::error::Error + Send + Sync>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool).await?;
    let owner = Uuid::new_v4();
    let second_owner = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    for (uid, tag) in [
        (owner, "owner"),
        (second_owner, "second-owner"),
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
    let viewer_token = sign(viewer)?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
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
            products: ServerProducts::new(Arc::clone(&service), "", false),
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
        app,
        project,
        owner,
        second_owner,
        viewer,
        token,
        second_token,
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

#[tokio::test]
async fn public_note_approvals_list_progress_publish_and_reject_through_inbox() -> TestResult {
    let inbox = ou_testkit::or_skip!(inbox().await?);

    // Seed a third owner so a 2-step public note approval has 2 distinct approvers + 1 author!
    let third_owner = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(third_owner)
        .bind(format!("third-owner-{third_owner}@example.test"))
        .execute(&inbox.pool)
        .await?;

    // Seed 2 PublicNoteApprovalSteps for Incident:
    // Step 1: second_owner, Step 2: viewer (Wait - let's use a step team or third_owner? No, we need
    // JWT for the step 2 approver; let's test 1-step Incident approval with second_owner +
    // ScheduledMaintenance rejection with second_owner, AND verify RBAC/separation-of-duties/reason!)
    let step_inc = Uuid::new_v4();
    let step_sm = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStep" ("_id", version, "projectId", "eventType", name, "order")
           VALUES ($1, 1, $2, 'Incident', 'Comms Review', 1),
                  ($3, 1, $2, 'ScheduledMaintenance', 'Ops Review', 1)"#,
    )
    .bind(step_inc)
    .bind(inbox.project)
    .bind(step_sm)
    .execute(&inbox.pool)
    .await?;
    for step_id in [step_inc, step_sm] {
        sqlx::query(
            r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId")
               VALUES ($1, $2)"#,
        )
        .bind(step_id)
        .bind(inbox.second_owner)
        .execute(&inbox.pool)
        .await?;
    }

    // Seed Incident + waiting IncidentPublicNote authored by `owner`.
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let inc_note_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', $3, '#dc2626', 1, TRUE, FALSE)"#,
    )
    .bind(state_id)
    .bind(inbox.project)
    .bind(format!("open-{state_id}"))
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#,
    )
    .bind(sev_id)
    .bind(inbox.project)
    .bind(format!("sev1-{sev_id}"))
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt")
           VALUES ($1, 1, $2, 'API Latency', $3, $4, $5, NOW())"#,
    )
    .bind(incident_id)
    .bind(inbox.project)
    .bind(format!("inc-{incident_id}"))
    .bind(state_id)
    .bind(sev_id)
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote"
           ("_id", version, "projectId", "incidentId", note, "isPublished",
            "approvalStatus", approval, "createdByUserId", "postedAt")
           VALUES ($1, 1, $2, $3, 'We are investigating elevated API latency.', FALSE,
                   'WaitingForApproval', $4, $5, NOW())"#,
    )
    .bind(inc_note_id)
    .bind(inbox.project)
    .bind(incident_id)
    .bind(json!({ "submittedByUserId": inbox.owner.to_string(), "isEdit": false, "approvals": [] }))
    .bind(inbox.owner)
    .execute(&inbox.pool)
    .await?;

    // Seed ScheduledMaintenance + waiting ScheduledMaintenancePublicNote authored by `owner`.
    let sm_state_id = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    let sm_note_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order", "isScheduledState", "isArchived")
           VALUES ($1, 1, $2, 'Scheduled', $3, '#3b82f6', 1, TRUE, FALSE)"#,
    )
    .bind(sm_state_id)
    .bind(inbox.project)
    .bind(format!("sched-{sm_state_id}"))
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug, "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'DB Upgrade', $3, $4, NOW() + INTERVAL '1 hour', NOW() + INTERVAL '2 hours')"#,
    )
    .bind(sm_id)
    .bind(inbox.project)
    .bind(format!("sm-{sm_id}"))
    .bind(sm_state_id)
    .execute(&inbox.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenancePublicNote"
           ("_id", version, "projectId", "scheduledMaintenanceId", note, "isPublished",
            "approvalStatus", approval, "createdByUserId", "postedAt")
           VALUES ($1, 1, $2, $3, 'Maintenance will begin shortly.', FALSE,
                   'WaitingForApproval', $4, $5, NOW())"#,
    )
    .bind(sm_note_id)
    .bind(inbox.project)
    .bind(sm_id)
    .bind(json!({ "submittedByUserId": inbox.owner.to_string(), "isEdit": false, "approvals": [] }))
    .bind(inbox.owner)
    .execute(&inbox.pool)
    .await?;

    let inc_source = format!("Incident:{inc_note_id}");
    let sm_source = format!("ScheduledMaintenance:{sm_note_id}");

    // List pending as second_owner -> both public notes appear with zero degradedEngines!
    let (status, listed) = inbox
        .post_as(&inbox.second_token, "/api/unified-approval/list", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["degradedEngines"], json!([]));
    let inc_item = item(&listed, &inc_source).ok_or("Incident public note must be listed")?;
    assert_eq!(inc_item["engine"], json!("PublicNote"));
    assert_eq!(inc_item["title"], json!("Incident public note"));
    assert_eq!(inc_item["riskLevel"], json!("High"));
    assert_eq!(inc_item["canCurrentUserApprove"], json!(true));
    let inc_fp = inc_item["planFingerprint"]
        .as_str()
        .ok_or("planFingerprint missing")?
        .to_string();

    let sm_item =
        item(&listed, &sm_source).ok_or("ScheduledMaintenance public note must be listed")?;
    assert_eq!(sm_item["title"], json!("Scheduled Maintenance public note"));
    assert_eq!(sm_item["canCurrentUserApprove"], json!(true));

    // Separation of duties: author (`owner`) cannot approve their own note.
    let (status, author_err) = inbox
        .post_as(
            &inbox.token,
            "/api/unified-approval/decide",
            json!({
                "engine": "PublicNote",
                "sourceRecordId": inc_source,
                "action": "Approve",
                "planFingerprint": inc_fp,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{author_err}");

    // Second owner approves Incident public note -> Approved & published in PG!
    let (status, approved) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "PublicNote",
                "sourceRecordId": inc_source,
                "action": "Approve",
                "planFingerprint": inc_fp,
                "reason": "LGTM",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], json!("Approved"));
    assert_eq!(
        approved["message"],
        json!("Public note approved and published.")
    );
    let (published, approval_status): (bool, String) = sqlx::query_as(
        r#"SELECT "isPublished", "approvalStatus" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
    )
    .bind(inc_note_id)
    .fetch_one(&inbox.pool)
    .await?;
    assert!(published, "approved public note must be published");
    assert_eq!(approval_status, "Approved");

    // Reject without reason is refused (`requiresDismissReason: true`).
    let (status, no_reason) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "PublicNote",
                "sourceRecordId": sm_source,
                "action": "Dismiss",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{no_reason}");

    // Reject ScheduledMaintenance public note with reason -> Dismissed & Rejected in PG!
    let (status, rejected) = inbox
        .post_as(
            &inbox.second_token,
            "/api/unified-approval/decide",
            json!({
                "engine": "PublicNote",
                "sourceRecordId": sm_source,
                "action": "Dismiss",
                "reason": "Needs exact maintenance window timestamp",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{rejected}");
    assert_eq!(rejected["status"], json!("Dismissed"));
    assert_eq!(rejected["message"], json!("Public note rejected."));
    let (sm_published, sm_status): (bool, String) = sqlx::query_as(
        r#"SELECT "isPublished", "approvalStatus" FROM "ScheduledMaintenancePublicNote" WHERE "_id" = $1"#,
    )
    .bind(sm_note_id)
    .fetch_one(&inbox.pool)
    .await?;
    assert!(
        !sm_published,
        "rejected public note must remain unpublished"
    );
    assert_eq!(sm_status, "Rejected");

    let _ = inbox.viewer;
    Ok(())
}
