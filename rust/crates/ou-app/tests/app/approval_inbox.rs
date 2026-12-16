//! The approval inbox's runbook steps and workflow approvals (#14411), decided through their
//! own engines: a runbook step waiting for approval is approved and its run queued to go on,
//! and a workflow's Request Approval step is approved and its run queued to resume on its
//! Approved port. Another project's runs are not this project's.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::unified_approval::{build_unified_approval_router, UnifiedApprovalState};
use ou_ai::{AiState, LLMProviderConfig, LlmType};
use ou_app::approval_inbox::{RunbookStepApprovals, WorkflowApprovals};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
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
    InMemoryWorkflowStore, WorkflowEngine,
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
    app: Router,
    project: Uuid,
    owner: Uuid,
    token: String,
    runbook_store: Arc<PgRunbookStore>,
    runbook_queue: Arc<InMemoryRunbookQueue>,
    workflow_engine: Arc<WorkflowEngine>,
    workflow_queue: Arc<InMemoryWorkflowQueue>,
}

impl Inbox {
    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("tenantid", self.project.to_string())
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.token))
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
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

fn workflow_request(project: Uuid, node_id: &str) -> Result<ApprovalRecord, serde_json::Error> {
    let now = Utc::now();
    let log = "8d1f6a52-0d7e-4c55-9a3b-5f2f3f1c2b11";
    serde_json::from_value(json!({
        "approvalId": format!("{log}:{node_id}"),
        "projectId": project.to_string(),
        "workflowId": "0b6c7a1e-63c5-4b1e-9f50-7c1a3a0e9d22",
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

async fn inbox() -> Result<Option<Inbox>, Box<dyn std::error::Error + Send + Sync>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool).await?;
    let owner = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(owner)
        .bind(format!("owner-{owner}@example.test"))
        .execute(&pool)
        .await?;

    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        &owner.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        &owner.to_string(),
        &project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let runbook_store = Arc::new(PgRunbookStore::new(pool.clone()));
    let (engine, runbook_queue) = RunbookExecutionEngine::in_memory();
    let runbook_engine = Arc::new(engine.with_pg_store(Arc::clone(&runbook_store)));
    let workflow_queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut workflow = WorkflowEngine::in_memory(
        Arc::new(InMemoryWorkflowStore::default()),
        Arc::clone(&workflow_queue) as Arc<dyn ou_workflow::WorkflowQueue>,
    );
    workflow.approval_store = Arc::new(ApprovalStore::new(Arc::new(
        InMemoryApprovalStorage::default(),
    )));
    let workflow_engine = Arc::new(workflow);

    let ai = Arc::new(
        AiState::new(LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: None,
            is_global_provider: true,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        })
        .with_auth_resolver(auth),
    );
    let state = UnifiedApprovalState::new(ai)
        .with_source(Arc::new(RunbookStepApprovals::new(
            service,
            Arc::clone(&runbook_store),
            runbook_engine,
        )))
        .with_source(Arc::new(WorkflowApprovals::new(Arc::clone(
            &workflow_engine,
        ))));
    Ok(Some(Inbox {
        _db: db,
        pool,
        app: build_unified_approval_router(Arc::new(state)),
        project,
        owner,
        token,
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
    assert_eq!(
        waiting["deepLinkPath"],
        json!(format!(
            "/dashboard/{}/runbooks/executions/{run}",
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
    let request = workflow_request(inbox.project, "approve-deploy")?;
    inbox
        .workflow_engine
        .approval_store
        .create(&request)
        .await?;
    let theirs = workflow_request(Uuid::new_v4(), "their-step")?;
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
