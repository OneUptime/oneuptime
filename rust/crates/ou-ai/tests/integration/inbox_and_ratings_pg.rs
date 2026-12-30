//! The approval inbox and Ask AI's ratings on PostgreSQL.
//!
//! The approval inbox (#14411): `GET /api/unified-approval/pending`,
//! `POST /api/unified-approval/list` and `POST /api/unified-approval/decide`, sent as the
//! Dashboard's Closed-loop overview sends a decision (`{ engine, sourceRecordId, action,
//! planFingerprint, expectedApprovalStep }`), for the approvals ou-ai keeps: fixes OneUptime AI
//! proposed, approved through their two-approval rule and run, or dismissed; Ask AI answers
//! waiting on their person, listed but not decided here; and the kinds this server cannot
//! list or decide yet, said in words.
//!
//! Ask AI's ratings (#14462): `GET /api/ai-chat/ratings`, as Project Settings > AI > AI Results
//! reads it (`readAskAiProjectRatings`): the last 90 days' thumbs of the project's answers and
//! what the answers rated down drew on, for its owners and admins only.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::response::IntoResponse as _;
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::ask_ai_ratings::{
    build_ask_ai_ratings_router, AskAiRatingsState, ASK_AI_RATINGS_REFUSED_MESSAGE,
};
use ou_ai::auto_remediation::approval::{Decision, Person};
use ou_ai::remediation::compute_remediation_plan_fingerprint;
use ou_ai::unified_approval::{
    authenticated_member_context, build_unified_approval_router, AskAiApprovals,
    AutoRemediationApprovals, UnifiedApprovalEngine, UnifiedApprovalState, UnservedApprovals,
    APPROVAL_NOT_FOUND_MESSAGE, ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE, NOT_A_PROJECT_MEMBER_MESSAGE,
};
use ou_ai::{AiState, LLMProviderConfig, LlmType};
use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "unified-approval-secret";
const RISKY_COMMAND: &str = "kubectl rollout restart deployment/checkout -n default";

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    auth: Arc<InMemoryAuthResolver>,
    project: Uuid,
    other_project: Uuid,
    incident: Uuid,
    owner: (Uuid, String),
    second_owner: (Uuid, String),
    viewer: String,
    outsider: String,
}

impl Harness {
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("tenantid", self.project.to_string())
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
        let response = self.app.clone().oneshot(request.body(body)?).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }

    async fn list(&self, token: &str) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.call(
            Method::POST,
            "/api/unified-approval/list",
            Some(token),
            Some(json!({})),
        )
        .await
    }

    async fn decide(
        &self,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.call(
            Method::POST,
            "/api/unified-approval/decide",
            Some(token),
            Some(body),
        )
        .await
    }
}

async fn seed_project(
    pool: &PgPool,
    two_approvals: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi",
               "aiCurrentBalanceInUSDCents", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'Approvals', $2, true, 10000, $3)"#,
    )
    .bind(project)
    .bind(format!("approvals-{project}"))
    .bind(two_approvals)
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_user(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let user = Uuid::new_v4();
    let email = format!("approver-{user}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(user)
        .bind(&email)
        .execute(pool)
        .await?;
    Ok(user)
}

async fn seed_incident(pool: &PgPool, project: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
    let state = Uuid::new_v4();
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1)"#,
    )
    .bind(state)
    .bind(project)
    .bind(format!("state-{state}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project)
    .bind(format!("severity-{severity}"))
    .execute(pool)
    .await?;
    let incident = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Checkout is down', $3, $4, $5)"#,
    )
    .bind(incident)
    .bind(project)
    .bind(format!("incident-{incident}"))
    .bind(state)
    .bind(severity)
    .execute(pool)
    .await?;
    Ok(incident)
}

/// A cluster with AI fixes turned on, and its connected AI agent, which a kubectl fix is made for.
async fn seed_cluster(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let cluster: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug, "clusterIdentifier",
               "aiRemediationMode")
           VALUES (1, $1, 'prod-eks', 'prod-eks', 'prod-eks', 'RequireApproval') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let agent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion")
           VALUES (1, $1, $2, 'connected', $3, '18.7.0') RETURNING "_id""#,
    )
    .bind(project)
    .bind(cluster)
    .bind(Utc::now())
    .fetch_one(pool)
    .await?;
    Ok((cluster, agent))
}

/// A plan of one risky command, as OneUptime AI composes one: for the cluster's agent, which the
/// policy says needs an approval.
fn risky_plan((cluster, agent): (Uuid, Uuid)) -> Value {
    json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": agent.to_string(),
            "runnerNameSnapshot": "production agent",
            "kubernetesClusterId": cluster.to_string(),
            "command": RISKY_COMMAND,
            "policyVerdict": "RequiresApproval",
            "kubectlTier": "RiskyWrite"
        }]
    })
}

async fn seed_command_plan_fix(
    pool: &PgPool,
    project: Uuid,
    incident: Option<Uuid>,
    plan: &Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", status,
               "executionMode", "suggestionType", "commandPlan", "ruleNameSnapshot",
               "rationaleMarkdown")
           VALUES (1, $1, $2, 'Suggested', 'Suggest', 'CommandPlan', $3, 'Restart on 503s',
               'Checkout pods are wedged; a rolling restart clears them.')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .bind(plan)
    .fetch_one(pool)
    .await?)
}

async fn seed_runbook_fix(
    pool: &PgPool,
    project: Uuid,
    incident: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", status,
               "executionMode", "suggestionType", "runbookNameSnapshot", "ruleNameSnapshot")
           VALUES (1, $1, $2, 'Suggested', 'Suggest', 'Runbook', 'Restart checkout',
               'Restart on 503s')
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .fetch_one(pool)
    .await?)
}

/// An Ask AI answer of `user` waiting for them to approve the action it proposed.
async fn seed_ask_ai_answer(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let conversation = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "title", "createdByUserId")
           VALUES ($1, 1, $2, 'Why is checkout down?', $3)"#,
    )
    .bind(conversation)
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status)
           VALUES (1, $1, 'Chat', 'WaitingForApproval') RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let message = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" ("_id", "version", "projectId", "conversationId",
               "userId", "role", "contentInMarkdown", "status", "aiRunId", "toolActions")
           VALUES ($1, 1, $2, $3, $4, 'Assistant', 'I can restart it.', 'WaitingForApproval', $5, $6)"#,
    )
    .bind(message)
    .bind(project)
    .bind(conversation)
    .bind(user)
    .bind(run)
    .bind(json!([{
        "id": "call-1",
        "toolName": "execute_runbook",
        "title": "Run the Restart checkout runbook",
        "arguments": { "runbookId": Uuid::new_v4().to_string() },
        "status": "Pending",
        "requiresApproval": true
    }]))
    .execute(pool)
    .await?;
    Ok((conversation, message))
}

const TEST_UNSERVED_SECURITY_LIST_MSG: &str = "Security playbook test adapter unavailable.";
const TEST_UNSERVED_SECURITY_DECIDE_MSG: &str = "Security playbook test decision unavailable.";
const TEST_UNSERVED_PUBLIC_NOTE_LIST_MSG: &str = "Public note test adapter unavailable.";
const TEST_UNSERVED_PUBLIC_NOTE_DECIDE_MSG: &str = "Public note test decision unavailable.";

fn test_unserved_security_playbooks() -> UnservedApprovals {
    UnservedApprovals::new(
        UnifiedApprovalEngine::SecurityPlaybook,
        TEST_UNSERVED_SECURITY_LIST_MSG,
        TEST_UNSERVED_SECURITY_DECIDE_MSG,
    )
}

fn test_unserved_public_notes() -> UnservedApprovals {
    UnservedApprovals::new(
        UnifiedApprovalEngine::PublicNote,
        TEST_UNSERVED_PUBLIC_NOTE_LIST_MSG,
        TEST_UNSERVED_PUBLIC_NOTE_DECIDE_MSG,
    )
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool, true).await?;
    let other_project = seed_project(&pool, false).await?;
    let incident = seed_incident(&pool, project).await?;
    let (owner, second_owner, viewer, outsider) = (
        seed_user(&pool).await?,
        seed_user(&pool).await?,
        seed_user(&pool).await?,
        seed_user(&pool).await?,
    );

    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    for id in [project, other_project] {
        auth.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    for (user, role) in [
        (owner, Some("ProjectOwner")),
        (second_owner, Some("ProjectOwner")),
        (viewer, Some("Viewer")),
        (outsider, None),
    ] {
        auth.set_user_global_permissions(
            user.to_string(),
            UserGlobalAccessPermission {
                project_ids: role.map(|_| vec![project.to_string()]).unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(role) = role {
            auth.set_user_tenant_permissions(
                user.to_string(),
                project.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow(role)],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: Uuid| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner_token, second_token, viewer_token, outsider_token) = (
        token(owner)?,
        token(second_owner)?,
        token(viewer)?,
        token(outsider)?,
    );

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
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
        .with_auth_resolver(auth.clone()),
    );
    let ratings = build_ask_ai_ratings_router(Arc::new(AskAiRatingsState::new(
        Arc::clone(&ai),
        pool.clone(),
    )));
    let state = UnifiedApprovalState::new(ai)
        .with_source(Arc::new(AutoRemediationApprovals::new(
            pool.clone(),
            Arc::clone(&service),
        )))
        .with_source(Arc::new(test_unserved_security_playbooks()))
        .with_source(Arc::new(test_unserved_public_notes()))
        .with_source(Arc::new(AskAiApprovals::new(service)));
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_unified_approval_router(Arc::new(state)).merge(ratings),
        auth,
        project,
        other_project,
        incident,
        owner: (owner, owner_token),
        second_owner: (second_owner, second_token),
        viewer: viewer_token,
        outsider: outsider_token,
    }))
}

fn items_of(body: &Value) -> Vec<Value> {
    body["items"].as_array().cloned().unwrap_or_default()
}

fn find_item(body: &Value, source_record_id: &str) -> Option<Value> {
    items_of(body)
        .into_iter()
        .find(|item| item["sourceRecordId"] == json!(source_record_id))
}

#[tokio::test]
async fn only_a_signed_in_member_of_the_project_reaches_the_inbox() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .call(
            Method::POST,
            "/api/unified-approval/list",
            None,
            Some(json!({})),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    let (status, body) = h.list(&h.outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], json!(NOT_A_PROJECT_MEMBER_MESSAGE));

    let (status, body) = h
        .decide(
            &h.outsider,
            json!({ "engine": "AutoRemediation", "sourceRecordId": Uuid::new_v4().to_string(), "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    Ok(())
}

#[tokio::test]
async fn a_fix_waiting_for_two_approvals_is_listed_approved_twice_and_run() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let cluster = seed_cluster(&h.pool, h.project).await?;
    let plan = risky_plan(cluster);
    let fix = seed_command_plan_fix(&h.pool, h.project, Some(h.incident), &plan).await?;
    // Another project's fix is never this project's.
    let theirs = seed_command_plan_fix(&h.pool, h.other_project, None, &plan).await?;
    let fingerprint = compute_remediation_plan_fingerprint("CommandPlan", None, Some(&plan), None);

    let (status, listed) = h.list(&h.owner.1).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let item = find_item(&listed, &fix.to_string()).ok_or("the fix is listed")?;
    assert_eq!(item["id"], json!(format!("AutoRemediation:{fix}")));
    assert_eq!(item["engine"], json!("AutoRemediation"));
    assert_eq!(item["projectId"], json!(h.project.to_string()));
    assert_eq!(item["title"], json!("Approve AI command plan (1 command)"));
    assert_eq!(
        item["summary"],
        json!("Checkout pods are wedged; a rolling restart clears them.")
    );
    assert_eq!(item["riskLevel"], json!("High"));
    assert_eq!(item["status"], json!("Pending"));
    assert_eq!(item["requiredApprovals"], json!(2));
    assert_eq!(item["receivedApprovals"], json!(0));
    assert_eq!(item["planFingerprint"], json!(fingerprint));
    assert_eq!(item["actionPreview"], json!(RISKY_COMMAND));
    assert_eq!(item["subjectType"], json!("Incident"));
    assert_eq!(item["subjectId"], json!(h.incident.to_string()));
    assert_eq!(
        item["deepLinkPath"],
        json!(format!("/dashboard/{}/incidents/{}", h.project, h.incident))
    );
    assert_eq!(item["canCurrentUserApprove"], json!(true));
    assert_eq!(item["metadata"]["approvalStep"], json!("first"));
    assert!(find_item(&listed, &theirs.to_string()).is_none());
    assert_eq!(listed["countsByEngine"]["AutoRemediation"], json!(1));
    assert_eq!(listed["totalCount"], json!(1));

    // The same listing, its options in the query.
    let (status, pending) = h
        .call(
            Method::GET,
            "/api/unified-approval/pending?engines=AutoRemediation&riskLevels=High,Critical&limit=5",
            Some(&h.owner.1),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{pending}");
    assert_eq!(items_of(&pending).len(), 1);
    assert_eq!(pending["degradedEngines"], json!([]));

    // The first approval is recorded, and the fix waits for someone else.
    let (status, first) = h
        .decide(
            &h.owner.1,
            json!({
                "engine": "AutoRemediation",
                "sourceRecordId": fix.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
                "expectedApprovalStep": "first"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["status"], json!("AwaitingSecondApproval"));
    assert_eq!(first["isAwaitingMoreApprovals"], json!(true));
    assert_eq!(first["receivedApprovals"], json!(1));
    assert_eq!(first["requiredApprovals"], json!(2));
    assert_eq!(first["decidedByUserId"], json!(h.owner.0.to_string()));
    let first_approver: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "firstApprovedByUserId" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(fix)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(first_approver, Some(h.owner.0));

    // The inbox shows it waiting for a second approver, and not to the first one.
    let (_, listed) = h.list(&h.owner.1).await?;
    let item = find_item(&listed, &fix.to_string()).ok_or("still listed")?;
    assert_eq!(item["status"], json!("AwaitingSecondApproval"));
    assert_eq!(item["canCurrentUserApprove"], json!(false));
    let second_step = format!("second:{}", h.owner.0);
    assert_eq!(item["metadata"]["approvalStep"], json!(second_step));
    let (status, again) = h
        .decide(
            &h.owner.1,
            json!({
                "engine": "AutoRemediation",
                "sourceRecordId": fix.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
                "expectedApprovalStep": second_step
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert_eq!(
        again["message"],
        json!("You already approved this item. A different approver must provide the remaining approval.")
    );

    // What was shown must be what is approved.
    let (status, changed) = h
        .decide(
            &h.second_owner.1,
            json!({
                "engine": "AutoRemediation",
                "sourceRecordId": fix.to_string(),
                "action": "Approve",
                "planFingerprint": "0000000000000000"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{changed}");

    // A second person approves it, and the run of its commands is queued for a worker.
    let (status, second) = h
        .decide(
            &h.second_owner.1,
            json!({
                "engine": "AutoRemediation",
                "sourceRecordId": fix.to_string(),
                "action": "Approve",
                "planFingerprint": fingerprint,
                "expectedApprovalStep": second_step
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["status"], json!("Approved"));
    assert_eq!(second["isAwaitingMoreApprovals"], json!(false));
    assert_eq!(second["receivedApprovals"], json!(2));
    assert_eq!(
        second["message"],
        json!("Auto-remediation suggestion approved and execution started.")
    );
    let (status_now, approver): (String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT status, "approvedByUserId" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(fix)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(status_now, "Approved");
    assert_eq!(approver, Some(h.second_owner.0));
    // Its commands run one after the other, each once the last succeeded: a worker runs them,
    // and none is sent to the cluster's agent before.
    let queued: Vec<Value> =
        sqlx::query_scalar(r#"SELECT payload FROM "ou_jobs" WHERE queue = 'Worker'"#)
            .fetch_all(&h.pool)
            .await?;
    assert_eq!(
        queued,
        [json!({
            "jobName": "AutoRemediation:RunApprovedPlan",
            "data": { "suggestionId": fix.to_string() },
        })]
    );
    let sent: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunnerJob" WHERE "autoRemediationSuggestionId" = $1"#,
    )
    .bind(fix)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(sent, 0);

    // Decided, it leaves the inbox, and another project's fix is not found in this one.
    let (_, listed) = h.list(&h.owner.1).await?;
    assert!(find_item(&listed, &fix.to_string()).is_none());
    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({ "engine": "AutoRemediation", "sourceRecordId": theirs.to_string(), "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], json!(APPROVAL_NOT_FOUND_MESSAGE));
    Ok(())
}

#[tokio::test]
async fn a_dismissed_fix_is_dismissed_and_its_incident_says_so() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = seed_runbook_fix(&h.pool, h.project, h.incident).await?;

    let (_, listed) = h.list(&h.owner.1).await?;
    let item = find_item(&listed, &fix.to_string()).ok_or("the fix is listed")?;
    assert_eq!(
        item["title"],
        json!("Run remediation runbook: Restart checkout")
    );
    assert_eq!(item["riskLevel"], json!("Low"));
    assert_eq!(
        item["actionPreview"],
        json!("Start runbook \"Restart checkout\"")
    );
    assert_eq!(item["summary"], json!("Restart on 503s"));
    assert_eq!(item["requiredApprovals"], json!(1));
    assert_eq!(item["metadata"]["approvalStep"], json!("only"));

    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({
                "engine": "AutoRemediation",
                "sourceRecordId": fix.to_string(),
                "action": "Dismiss",
                "planFingerprint": item["planFingerprint"]
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], json!("Dismissed"));
    assert_eq!(
        body["message"],
        json!("Auto-remediation suggestion dismissed.")
    );
    let (status_now, dismissed_by): (String, Option<Uuid>) = sqlx::query_as(
        r#"SELECT status, "dismissedByUserId" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(fix)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(status_now, "Dismissed");
    assert_eq!(dismissed_by, Some(h.owner.0));
    let feed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(h.incident)
    .fetch_all(&h.pool)
    .await?;
    assert!(
        feed.iter().any(|entry| entry
            == "⚡ Dismissed the **auto-remediation suggestion**: runbook \"Restart checkout\" will not be run."),
        "{feed:?}"
    );

    // Dismissed, it is no longer waiting on anyone.
    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({ "engine": "AutoRemediation", "sourceRecordId": fix.to_string(), "action": "Dismiss" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn a_member_who_may_not_read_fixes_sees_none_and_decides_none() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = seed_runbook_fix(&h.pool, h.project, h.incident).await?;
    let (status, listed) = h.list(&h.viewer).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(find_item(&listed, &fix.to_string()).is_none());
    assert_eq!(listed["countsByEngine"]["AutoRemediation"], json!(0));
    let (status, body) = h
        .decide(
            &h.viewer,
            json!({ "engine": "AutoRemediation", "sourceRecordId": fix.to_string(), "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let still: String =
        sqlx::query_scalar(r#"SELECT status FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(fix)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(still, "Suggested");
    Ok(())
}

#[tokio::test]
async fn an_ask_ai_answer_is_listed_to_its_person_and_not_decided_here() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (conversation, message) = seed_ask_ai_answer(&h.pool, h.project, h.owner.0).await?;
    let source_record_id = format!("{conversation}:{message}");

    let (status, listed) = h.list(&h.owner.1).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let item = find_item(&listed, &source_record_id).ok_or("the answer is listed")?;
    assert_eq!(item["engine"], json!("AskAi"));
    assert_eq!(item["title"], json!("Run the Restart checkout runbook"));
    assert_eq!(item["riskLevel"], json!("High"));
    assert_eq!(item["subjectType"], json!("AIConversation"));
    assert_eq!(item["canCurrentUserApprove"], json!(false));
    assert_eq!(
        item["cannotApproveReason"],
        json!(ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE)
    );
    assert_eq!(item["metadata"]["toolCallIds"], json!(["call-1"]));
    assert_eq!(
        item["deepLinkPath"],
        json!(format!("/dashboard/{}/ai/chat/{conversation}", h.project))
    );

    // A question asked on an incident is answered on the incident's page.
    sqlx::query(
        r#"UPDATE "AIConversation" SET "incidentId" = $2, "createdByUserId" = NULL WHERE "_id" = $1"#,
    )
    .bind(conversation)
    .bind(h.incident)
    .execute(&h.pool)
    .await?;
    let (_, listed) = h.list(&h.owner.1).await?;
    let item = find_item(&listed, &source_record_id).ok_or("the answer is still listed")?;
    assert_eq!(
        item["deepLinkPath"],
        json!(format!("/dashboard/{}/incidents/{}", h.project, h.incident))
    );

    // Someone else's answer is theirs.
    let (_, theirs) = h.list(&h.second_owner.1).await?;
    assert!(find_item(&theirs, &source_record_id).is_none());

    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({ "engine": "AskAi", "sourceRecordId": source_record_id, "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!(ASK_AI_DECIDE_NOT_AVAILABLE_MESSAGE));
    let still: String =
        sqlx::query_scalar(r#"SELECT status FROM "AIConversationMessage" WHERE "_id" = $1"#)
            .bind(message)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(still, "WaitingForApproval");
    Ok(())
}

#[tokio::test]
async fn kinds_this_server_cannot_list_or_decide_yet_say_so() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, listed) = h.list(&h.owner.1).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["degradedEngines"],
        json!([
            { "engine": "SecurityPlaybook", "error": TEST_UNSERVED_SECURITY_LIST_MSG },
            { "engine": "PublicNote", "error": TEST_UNSERVED_PUBLIC_NOTE_LIST_MSG },
        ])
    );
    assert_eq!(
        listed["countsByEngine"],
        json!({
            "AutoRemediation": 0, "RunbookStep": 0, "SecurityPlaybook": 0,
            "PublicNote": 0, "AskAi": 0, "Workflow": 0
        })
    );
    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({ "engine": "SecurityPlaybook", "sourceRecordId": "run-1:step-1", "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!(TEST_UNSERVED_SECURITY_DECIDE_MSG));
    // An engine this inbox was not given.
    let (status, body) = h
        .decide(
            &h.owner.1,
            json!({ "engine": "Workflow", "sourceRecordId": "log:node", "action": "Approve" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("Approval engine \"Workflow\" is not enabled in this deployment.")
    );
    Ok(())
}

#[tokio::test]
async fn a_decision_names_its_engine_record_and_action() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for (body, message) in [
        (
            json!({ "engine": "Jira", "sourceRecordId": "x", "action": "Approve" }),
            "A valid approval engine is required (AutoRemediation, RunbookStep, SecurityPlaybook, PublicNote, AskAi, or Workflow).",
        ),
        (
            json!({ "engine": "AutoRemediation", "sourceRecordId": "  ", "action": "Approve" }),
            "Send the ID of the record to approve or dismiss, as sourceRecordId.",
        ),
        (
            json!({ "engine": "AutoRemediation", "sourceRecordId": "x", "action": "Maybe" }),
            "Send action as \"Approve\" or \"Dismiss\".",
        ),
        (
            json!({ "engine": "AutoRemediation", "sourceRecordId": "x", "action": "Approve", "from": "Email" }),
            "Invalid workspace source \"Email\".",
        ),
    ] {
        let (status, answer) = h.decide(&h.owner.1, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], json!(message));
    }
    let (status, answer) = h
        .call(
            Method::GET,
            "/api/unified-approval/pending?engines=Jira",
            Some(&h.owner.1),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        json!("Unknown approval engine \"Jira\".")
    );
    Ok(())
}

/// An answer of `project` rated `feedback`, last changed `days_ago`, that ran `tools`.
async fn seed_rated_answer(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    feedback: &str,
    days_ago: i64,
    tools: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let conversation = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "title", "createdByUserId")
           VALUES ($1, 1, $2, 'A question', $3)"#,
    )
    .bind(conversation)
    .bind(project)
    .bind(user)
    .execute(pool)
    .await?;
    let citations: Vec<Value> = tools
        .iter()
        .map(|tool| json!({ "toolName": tool, "label": "A source" }))
        .collect();
    let at = Utc::now() - Duration::days(days_ago);
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" ("_id", "version", "projectId", "conversationId",
               "userId", "role", "contentInMarkdown", "userFeedback", "citations",
               "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'Assistant', 'An answer.', $5, $6, $7, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(conversation)
    .bind(user)
    .bind(feedback)
    .bind(Value::Array(citations))
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ask_ai_ratings_count_the_projects_thumbs_and_what_rated_down_answers_drew_on() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    let user = h.owner.0;
    seed_rated_answer(&h.pool, h.project, user, "Up", 1, &["query_incidents"]).await?;
    seed_rated_answer(&h.pool, h.project, user, "Up", 3, &[]).await?;
    seed_rated_answer(
        &h.pool,
        h.project,
        user,
        "Down",
        2,
        &["query_incidents", "search_docs"],
    )
    .await?;
    seed_rated_answer(&h.pool, h.project, user, "Down", 5, &["search_incidents"]).await?;
    seed_rated_answer(&h.pool, h.project, user, "Down", 6, &[]).await?;
    // Too old, or another project's: not counted.
    seed_rated_answer(&h.pool, h.project, user, "Down", 120, &["query_monitors"]).await?;
    seed_rated_answer(
        &h.pool,
        h.other_project,
        user,
        "Down",
        1,
        &["query_monitors"],
    )
    .await?;

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/ai-chat/ratings")
        .header("tenantid", h.project.to_string())
        .header("authorization", format!("Bearer {}", h.owner.1))
        .body(Body::empty())?;
    let response = h.app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    let body: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    assert_eq!(
        body,
        json!({
            "sinceDays": 90,
            "helpful": 2,
            "notHelpful": 3,
            "ratedDownDrewOn": [
                { "source": "incidents", "answers": 2 },
                { "source": "docs", "answers": 1 },
                { "source": "nothing", "answers": 1 },
            ]
        })
    );

    let (status, refused) = h
        .call(Method::GET, "/api/ai-chat/ratings", Some(&h.viewer), None)
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["message"], json!(ASK_AI_RATINGS_REFUSED_MESSAGE));
    let (status, _) = h
        .call(Method::GET, "/api/ai-chat/ratings", None, None)
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Regression test for `#16359` (`R2-T5-02`): `POST /api/unified-approval/decide` must reject
/// read-only credentials (`mcp:read` delegation tokens with `ProjectOwner`) with 422
/// without altering the suggestion in PostgreSQL, `Person::assert_may_decide` must reject
/// read-only credentials, and `authenticated_member_context` / approval routes must reject
/// `is_sso_sign_in_awaited == true`.
#[tokio::test]
async fn unified_approval_rejects_read_only_credential_and_sso_awaited() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let fix = seed_runbook_fix(&h.pool, h.project, h.incident).await?;

    // Register a ProjectOwner mcp:read delegation token (can_write = false).
    h.auth.add_mcp_token(
        "ro-approval-token",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-ro".to_string(),
            client_name: "Read-Only MCP".to_string(),
            user_id: h.owner.0.to_string(),
            project_id: h.project.to_string(),
            can_write: false,
        },
    );

    // Read-only listing (pending + list) still succeeds.
    let pending_resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/unified-approval/pending")
                .header("tenantid", h.project.to_string())
                .header("x-oneuptime-mcp-delegation", "ro-approval-token")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(pending_resp.status(), StatusCode::OK);

    // Deciding (Approve or Dismiss) with a read-only credential MUST fail with 422.
    for action in ["Approve", "Dismiss"] {
        let body = json!({
            "engine": "AutoRemediation",
            "sourceRecordId": fix.to_string(),
            "action": action,
            "reason": "should be rejected",
        });
        let resp = h
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/unified-approval/decide")
                    .header("tenantid", h.project.to_string())
                    .header("content-type", "application/json")
                    .header("x-oneuptime-mcp-delegation", "ro-approval-token")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        assert_eq!(
            resp.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "read-only credential must be denied 422 on decide ({action})"
        );
    }
    let status_after: String =
        sqlx::query_scalar(r#"SELECT status FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(fix)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(
        status_after, "Suggested",
        "read-only credential must leave suggestion unchanged"
    );

    // Direct defense-in-depth check on `Person::assert_may_decide`.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(h.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let mut ro_props =
        InteractionProps::for_user(h.owner.0.to_string(), Some(h.project.to_string()));
    ro_props.is_read_only_credential = true;
    ro_props.user_tenant_access_permission.insert(
        h.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let person = Person {
        service: &service,
        props: &ro_props,
    };
    let direct_res = person
        .assert_may_decide(Decision::Approve, h.project, fix, None)
        .await;
    assert!(
        matches!(direct_res, Err(DbError::NotAuthorized(_))),
        "Person::assert_may_decide must forbid read-only credentials: {direct_res:?}"
    );

    // `is_sso_sign_in_awaited == true` must be refused by `authenticated_member_context`.
    let mut sso_props =
        InteractionProps::for_user(h.owner.0.to_string(), Some(h.project.to_string()));
    sso_props.user_tenant_access_permission.insert(
        h.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: true,
        },
    );
    let sso_res = authenticated_member_context(&sso_props, Utc::now());
    let refused = sso_res.err().ok_or("somebody awaited to sign in passed")?;
    assert_eq!(
        refused.into_response().status(),
        StatusCode::NOT_ACCEPTABLE,
        "authenticated_member_context must reject callers with is_sso_sign_in_awaited=true"
    );

    // And over HTTP when a project requires SSO and the caller has not completed SSO.
    let sso_project = seed_project(&h.pool, false).await?;
    h.auth.add_project(ProjectAuthState {
        project_id: sso_project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: true,
    });
    h.auth.set_user_tenant_permissions(
        h.owner.0.to_string(),
        sso_project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: true,
        },
        Vec::new(),
    );
    let sso_decide = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/unified-approval/decide")
                .header("tenantid", sso_project.to_string())
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", h.owner.1))
                .body(Body::from(
                    json!({
                        "engine": "AutoRemediation",
                        "sourceRecordId": fix.to_string(),
                        "action": "Dismiss",
                        "reason": "no sso"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(
        sso_decide.status(),
        StatusCode::NOT_ACCEPTABLE,
        "SSO-awaited caller must be denied on unified-approval/decide"
    );
    Ok(())
}
