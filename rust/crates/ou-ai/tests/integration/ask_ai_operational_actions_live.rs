//! Live PostgreSQL integration tests for `#16117`: all 28 operational write actions wired
//! into Ask AI's `AskForApproval` / `AutoRun` / `ReadOnly` lifecycle, approval cards,
//! `respond-to-approval`, `UnifiedApproval` inbox resume flow, always-ask Data Security gates,
//! and caller RBAC checks.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::ask_ai::actions::READ_ONLY_TOLD_MODEL;
use ou_ai::ask_ai::{CHAT_TITLE_FEATURE, OBSERVABILITY_CHAT_FEATURE};
use ou_ai::data_security_actions::{install_data_security_buttons, DataSecurityButtons, PressedBy};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::setup_actions::words::{ActionEffects, CardWords, Sentence};
use ou_ai::setup_actions::{ActionFailure, ActionResult, Prepared, SetupRefusal};
use ou_ai::store::{AiPipelineStore, LlmLogRecord, LlmLogStatus, PgAiPipelinesStore};
use ou_ai::unified_approval::{
    build_unified_approval_router, AskAiApprovals, UnifiedApprovalState,
};
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    DbError, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

/// Stands in for the code behind Data Security's buttons, which this crate cannot reach: it
/// writes a decision into the issue, and only an accepted risk asks first in every mode.
#[derive(Debug)]
pub(crate) struct StandInButtons;

fn accepts_the_risk(args: &Map<String, Value>) -> bool {
    args.get("change").and_then(Value::as_str) == Some("accept-risk")
}

#[async_trait]
impl DataSecurityButtons for StandInButtons {
    fn title(&self, _action: &str, args: &Map<String, Value>) -> Sentence {
        Sentence::plain(if accepts_the_risk(args) {
            "Accept the risk of an issue"
        } else {
            "Reopen an issue"
        })
    }

    fn asks_in_every_mode(
        &self,
        _action: &str,
        args: &Map<String, Value>,
        _words: &CardWords,
    ) -> bool {
        accepts_the_risk(args)
    }

    async fn prepare(
        &self,
        _action: &str,
        args: Map<String, Value>,
        _by: PressedBy<'_>,
    ) -> Prepared {
        Prepared {
            words: CardWords {
                title: Some(Sentence::plain(
                    "Accept the risk of Store exposed on prod-db",
                )),
                effects: Some(ActionEffects {
                    changes: vec![Sentence::plain("The issue stops counting as open.")],
                    ..ActionEffects::default()
                }),
                ..CardWords::default()
            },
            arguments: args,
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        _action: &str,
        _args: &Map<String, Value>,
        _by: PressedBy<'_>,
    ) -> Option<SetupRefusal> {
        None
    }

    async fn run(
        &self,
        _action: &str,
        args: &Map<String, Value>,
        by: PressedBy<'_>,
    ) -> Result<ActionResult, ActionFailure> {
        let issue = args.get("dataSecurityIssueId").and_then(Value::as_str);
        let status = if accepts_the_risk(args) {
            "Accepted"
        } else {
            "Open"
        };
        sqlx::query(
            r#"UPDATE "DataSecurityIssue" SET "status" = $3
               WHERE "_id" = $1::uuid AND "projectId" = $2"#,
        )
        .bind(issue)
        .bind(by.project_id)
        .bind(status)
        .execute(by.pool)
        .await
        .map_err(|error| ActionFailure::Failed(error.to_string()))?;
        Ok(ActionResult {
            text_for_llm: format!("The issue is {status}."),
            row_count: 1,
            citation: Sentence::plain("Changed an issue"),
            citation_target: None,
            card: None,
            record_seen: None,
        })
    }
}

#[derive(Debug, Clone)]
enum ScriptReply {
    Call {
        id: String,
        tool: String,
        args: Map<String, Value>,
    },
    Calls(Vec<(String, String, Map<String, Value>)>),
    Answer(String),
}

#[derive(Debug)]
struct ScriptedLlm {
    seen: Mutex<Vec<AiLogRequest>>,
    script: Mutex<VecDeque<ScriptReply>>,
}

impl ScriptedLlm {
    fn new(replies: Vec<ScriptReply>) -> Self {
        Self {
            seen: Mutex::new(Vec::new()),
            script: Mutex::new(replies.into()),
        }
    }

    fn chat_calls(&self) -> Vec<AiLogRequest> {
        self.seen
            .lock()
            .iter()
            .filter(|req| req.feature == OBSERVABILITY_CHAT_FEATURE)
            .cloned()
            .collect()
    }
}

fn ok_response(
    request: &AiLogRequest,
    content: String,
    tool_calls: Option<Vec<LLMToolCall>>,
) -> AiLogResponse {
    let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
    log.total_tokens = 100;
    log.completion_tokens = 25;
    log.cost_in_usd_cents = 1;
    let stop_reason = if tool_calls.is_some() {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    };
    AiLogResponse {
        content,
        tool_calls,
        stop_reason: Some(stop_reason),
        reasoning: None,
        llm_log_id: Uuid::new_v4(),
        llm_log: log,
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.seen.lock().push(request.clone());
        if request.feature == CHAT_TITLE_FEATURE {
            return Ok(ok_response(&request, "Ops chat".to_string(), None));
        }
        let reply = self
            .script
            .lock()
            .pop_front()
            .unwrap_or_else(|| ScriptReply::Answer("Done.".to_string()));
        match reply {
            ScriptReply::Call { id, tool, args } => Ok(ok_response(
                &request,
                String::new(),
                Some(vec![LLMToolCall {
                    id,
                    name: tool,
                    arguments: args,
                    arguments_parse_error: None,
                }]),
            )),
            ScriptReply::Calls(calls) => Ok(ok_response(
                &request,
                String::new(),
                Some(
                    calls
                        .into_iter()
                        .map(|(id, tool, args)| LLMToolCall {
                            id,
                            name: tool,
                            arguments: args,
                            arguments_parse_error: None,
                        })
                        .collect(),
                ),
            )),
            ScriptReply::Answer(text) => Ok(ok_response(&request, text, None)),
        }
    }
}

#[derive(Debug, Default)]
struct StaticBackend;

#[async_trait]
impl LlmCompletionBackend for StaticBackend {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::Unanswered(
            "static backend unused in Ask AI test".to_string(),
        ))
    }
}

fn provider_config() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-static".to_string()),
        base_url: None,
        model_name: Some("static-model".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

struct OpsHarness {
    pool: PgPool,
    app: Router,
    state: Arc<AiState>,
    service: Arc<PgService>,
    resolver: Arc<InMemoryAuthResolver>,
    llm: Arc<ScriptedLlm>,
    project: Uuid,
    owner: Uuid,
    viewer: Uuid,
}

impl OpsHarness {
    async fn new(pool: PgPool, replies: Vec<ScriptReply>) -> Result<Self, Failure> {
        let project = Uuid::new_v4();
        let owner = Uuid::new_v4();
        let viewer = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "aiCurrentBalanceInUSDCents")
               VALUES ($1, 1, 'Ops Actions', $2, TRUE, 10000)"#,
        )
        .bind(project)
        .bind(format!("ops-actions-{project}"))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(owner, "owner"), (viewer, "viewer")] {
            let email = format!("{tag}-{uid}@example.test");
            sqlx::query(r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, $2, $3, $3)"#)
                .bind(uid)
                .bind(tag)
                .bind(&email)
                .execute(&pool)
                .await?;
        }

        let resolver = Arc::new(InMemoryAuthResolver::new(
            ["ops", "actions", "secret"].join("-"),
        ));
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            owner.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        resolver.set_user_tenant_permissions(
            viewer.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectMember"),
                    UserPermission::block("CreateIncidentInternalNote"),
                ],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );

        let llm = Arc::new(ScriptedLlm::new(replies));
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
        let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(
            &mut hooks,
            &ou_model_hooks::ModelHookDeps::new().with_postgres(pool.clone()),
        )?;
        crate::record_defaults::register(&mut hooks, &pool)?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let pipelines = PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service));
        let state = Arc::new(
            AiState::with_pipeline_store(
                provider_config(),
                billing,
                Arc::new(StaticBackend) as Arc<dyn LlmCompletionBackend>,
                Arc::new(pipelines) as Arc<dyn AiPipelineStore>,
            )
            .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
            .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>)
            .with_dashboard_url("https://oneuptime.example/dashboard"),
        );
        let app = build_app_pipelines_router(Arc::clone(&state));
        Ok(Self {
            pool,
            app,
            state,
            service,
            resolver,
            llm,
            project,
            owner,
            viewer,
        })
    }

    fn session(&self, user: Uuid) -> Result<String, Failure> {
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?)
    }

    async fn post_uri(
        &self,
        router: &Router,
        user: Uuid,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let token = self.session(user)?;
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("tenantid", self.project.to_string())
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let resp = router.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        Ok((status, json))
    }

    async fn post_as(
        &self,
        user: Uuid,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        self.post_uri(&self.app, user, &format!("/api/ai-chat/{path}"), body)
            .await
    }

    async fn ask_as(
        &self,
        user: Uuid,
        content: &str,
        mode: &str,
    ) -> Result<(Uuid, Uuid, Uuid), Failure> {
        let (status, reply) = self
            .post_as(
                user,
                "send-message",
                json!({
                    "content": content,
                    "permissionMode": mode,
                }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "send-message failed: {reply}");
        let conv = Uuid::parse_str(reply["conversationId"].as_str().unwrap_or_default())?;
        let msg = Uuid::parse_str(reply["assistantMessageId"].as_str().unwrap_or_default())?;
        let run = Uuid::parse_str(reply["aiRunId"].as_str().unwrap_or_default())?;
        Ok((conv, msg, run))
    }

    async fn wait_run_status(&self, run_id: Uuid, expected: &str) -> Result<String, Failure> {
        for _ in 0..160 {
            let status: Option<String> =
                sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
                    .bind(run_id)
                    .fetch_optional(&self.pool)
                    .await?;
            if let Some(status) = status {
                if status == expected
                    || (expected == "Completed"
                        && matches!(status.as_str(), "Completed" | "Error" | "Cancelled"))
                {
                    return Ok(status);
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let status: Option<String> =
            sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(status.unwrap_or_else(|| "Missing".to_string()))
    }

    async fn tool_actions_of(&self, message_id: Uuid) -> Result<Vec<Value>, Failure> {
        let value: Option<Value> = sqlx::query_scalar(
            r#"SELECT "toolActions" FROM "AIConversationMessage" WHERE "_id" = $1"#,
        )
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default())
    }
}

fn json_obj(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operational_actions_pause_in_ask_for_approval_execute_on_approve_and_inbox_and_skip_on_deny(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let incident_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let workflow_id = Uuid::new_v4();

    let h = OpsHarness::new(
        pool,
        vec![
            // Turn 1: acknowledge_incident + create_incident_note in AskForApproval
            ScriptReply::Calls(vec![
                (
                    "call-ack".to_string(),
                    "acknowledge_incident".to_string(),
                    json_obj(json!({ "incidentId": incident_id.to_string() })),
                ),
                (
                    "call-note".to_string(),
                    "create_incident_note".to_string(),
                    json_obj(json!({
                        "incidentId": incident_id.to_string(),
                        "note": "Investigated DB saturation from Ask AI."
                    })),
                ),
            ]),
            ScriptReply::Answer("Acknowledged and added internal note.".to_string()),
            // Turn 2: page_on_call_policy approved via UnifiedApproval inbox
            ScriptReply::Call {
                id: "call-page".to_string(),
                tool: "page_on_call_policy".to_string(),
                args: json_obj(json!({
                    "onCallDutyPolicyId": policy_id.to_string(),
                    "incidentId": incident_id.to_string()
                })),
            },
            ScriptReply::Answer("Paged the on-call policy.".to_string()),
            // Turn 3: update_workflow denied via respond-to-approval
            ScriptReply::Call {
                id: "call-wf".to_string(),
                tool: "update_workflow".to_string(),
                args: json_obj(json!({
                    "workflowId": workflow_id.to_string(),
                    "name": "Renamed By Ask AI"
                })),
            },
            ScriptReply::Answer("Skipped updating the workflow.".to_string()),
        ],
    )
    .await?;

    // Seed incident states (Created + Acknowledged), severity, incident, on-call policy, and workflow.
    let state_open = Uuid::new_v4();
    let state_ack = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', $3, '#dc2626', 1, TRUE, FALSE, FALSE),
                  ($4, 1, $2, 'Acknowledged', $5, '#f59e0b', 2, FALSE, TRUE, FALSE)"#,
    )
    .bind(state_open)
    .bind(h.project)
    .bind(format!("open-{state_open}"))
    .bind(state_ack)
    .bind(format!("ack-{state_ack}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#,
    )
    .bind(sev_id)
    .bind(h.project)
    .bind(format!("sev1-{sev_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt", "incidentNumber", "incidentNumberWithPrefix")
           VALUES ($1, 1, $2, 'Primary DB spike', $3, $4, $5, NOW(), 7, 'INC-7')"#,
    )
    .bind(incident_id)
    .bind(h.project)
    .bind(format!("inc-{incident_id}"))
    .bind(state_open)
    .bind(sev_id)
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug, "isArchived")
           VALUES ($1, 1, $2, 'Primary SRE', $3, FALSE)"#,
    )
    .bind(policy_id)
    .bind(h.project)
    .bind(format!("policy-{policy_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", version, "projectId", name, slug, description, "isEnabled", "isArchived", "graphRevision")
           VALUES ($1, 1, $2, 'Original Workflow', $3, 'Before edit', FALSE, FALSE, 1)"#,
    )
    .bind(workflow_id)
    .bind(h.project)
    .bind(format!("wf-{workflow_id}"))
    .execute(&h.pool)
    .await?;

    // Turn 1: pauses for approval with both operational actions pending; 0 writes committed yet.
    let (conv1, msg1, run1) = h
        .ask_as(
            h.owner,
            "Acknowledge this incident and add an internal note.",
            "AskForApproval",
        )
        .await?;
    assert_eq!(
        h.wait_run_status(run1, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let pending = h.tool_actions_of(msg1).await?;
    assert_eq!(pending.len(), 2, "{pending:?}");
    assert_eq!(pending[0]["toolName"], "acknowledge_incident");
    assert_eq!(pending[0]["status"], "Pending");
    // The person is asked about records by the names they know them by.
    assert_eq!(pending[0]["title"], "Acknowledge incident INC-7");
    assert_eq!(pending[1]["toolName"], "create_incident_note");
    assert_eq!(
        pending[1]["title"],
        "Add private internal note to incident INC-7"
    );
    let notes_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(notes_before, 0);

    // Approve both via respond-to-approval -> real PG rows written via PgService!
    let (status, reply) = h
        .post_as(
            h.owner,
            "respond-to-approval",
            json!({
                "conversationId": conv1.to_string(),
                "assistantMessageId": msg1.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(h.wait_run_status(run1, "Completed").await?, "Completed");

    let timeline_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "incidentStateId" = $2"#,
    )
    .bind(incident_id)
    .bind(state_ack)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        timeline_count, 1,
        "acknowledge_incident must create timeline row"
    );

    let saved_note: Option<String> =
        sqlx::query_scalar(r#"SELECT "note" FROM "IncidentInternalNote" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_optional(&h.pool)
            .await?;
    assert_eq!(
        saved_note.as_deref(),
        Some("Investigated DB saturation from Ask AI.")
    );

    // Turn 2: page_on_call_policy pauses -> approved via UnifiedApproval inbox (AskAiApprovals)!
    let (conv2, msg2, run2) = h
        .ask_as(h.owner, "Page the Primary SRE policy.", "AskForApproval")
        .await?;
    assert_eq!(
        h.wait_run_status(run2, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let inbox = build_unified_approval_router(Arc::new(
        UnifiedApprovalState::new(Arc::clone(&h.state)).with_source(Arc::new(
            AskAiApprovals::new(Arc::clone(&h.service)).with_turns(Arc::clone(&h.state)),
        )),
    ));
    let (list_status, listed) = h
        .post_uri(&inbox, h.owner, "/api/unified-approval/list", json!({}))
        .await?;
    assert_eq!(list_status, StatusCode::OK, "{listed}");
    let expected_source_id = format!("{conv2}:{msg2}");
    let item = listed["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|it| it["sourceRecordId"] == json!(expected_source_id))
        })
        .cloned()
        .ok_or("expected page_on_call_policy item in UnifiedApproval inbox")?;
    assert_eq!(item["engine"], json!("AskAi"));
    assert_eq!(
        item["title"],
        json!("Page on-call policy \"Primary SRE\" for incident INC-7")
    );
    assert_eq!(item["canCurrentUserApprove"], json!(true), "{item}");
    let (decide_status, decided) = h
        .post_uri(
            &inbox,
            h.owner,
            "/api/unified-approval/decide",
            json!({
                "engine": "AskAi",
                "sourceRecordId": expected_source_id,
                "action": "Approve",
                "planFingerprint": item["planFingerprint"],
            }),
        )
        .await?;
    assert_eq!(decide_status, StatusCode::OK, "{decided}");
    assert_eq!(decided["status"], json!("Approved"), "{decided}");
    assert_eq!(h.wait_run_status(run2, "Completed").await?, "Completed");
    let actions2 = h.tool_actions_of(msg2).await?;
    let page_logs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "projectId" = $1 AND "onCallDutyPolicyId" = $2"#,
    )
    .bind(h.project)
    .bind(policy_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        page_logs, 1,
        "page_on_call_policy approved from UnifiedApproval inbox must create execution log; actions={actions2:?}"
    );

    // Turn 3: update_workflow pauses -> denied -> workflow stays untouched.
    let (conv3, msg3, run3) = h
        .ask_as(h.owner, "Rename workflow.", "AskForApproval")
        .await?;
    assert_eq!(
        h.wait_run_status(run3, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let (status, reply) = h
        .post_as(
            h.owner,
            "respond-to-approval",
            json!({
                "conversationId": conv3.to_string(),
                "assistantMessageId": msg3.to_string(),
                "approved": false,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(h.wait_run_status(run3, "Completed").await?, "Completed");
    let wf_name: String = sqlx::query_scalar(r#"SELECT "name" FROM "Workflow" WHERE "_id" = $1"#)
        .bind(workflow_id)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(wf_name, "Original Workflow");
    let actions3 = h.tool_actions_of(msg3).await?;
    assert_eq!(actions3[0]["status"], "Denied");

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operational_actions_auto_run_vs_always_ask_read_only_and_rbac_refusal() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let incident_id = Uuid::new_v4();
    let store_id = Uuid::new_v4();
    let ds_issue_id = Uuid::new_v4();
    install_data_security_buttons(Arc::new(StandInButtons));

    let h = OpsHarness::new(
        pool,
        vec![
            // Turn 1 (AutoRun): create_incident_note runs immediately without pausing!
            ScriptReply::Call {
                id: "call-auto-note".to_string(),
                tool: "create_incident_note".to_string(),
                args: json_obj(json!({
                    "incidentId": incident_id.to_string(),
                    "note": "Auto-run note saved immediately."
                })),
            },
            ScriptReply::Answer("Added the note right away.".to_string()),
            // Turn 2 (AutoRun): change_data_security_issue(reopen) runs immediately without pausing!
            ScriptReply::Call {
                id: "call-reopen".to_string(),
                tool: "change_data_security_issue".to_string(),
                args: json_obj(json!({
                    "dataSecurityIssueId": ds_issue_id.to_string(),
                    "change": "reopen"
                })),
            },
            ScriptReply::Answer("Reopened the Data Security issue.".to_string()),
            // Turn 3 (AutoRun): change_data_security_issue(accept-risk) MUST pause even in AutoRun!
            ScriptReply::Call {
                id: "call-accept".to_string(),
                tool: "change_data_security_issue".to_string(),
                args: json_obj(json!({
                    "dataSecurityIssueId": ds_issue_id.to_string(),
                    "change": "accept-risk",
                    "reason": "Temporary migration window"
                })),
            },
            ScriptReply::Answer("Accepted risk after approval.".to_string()),
            // Turn 4 (ReadOnly): forced acknowledge_incident is refused cleanly!
            ScriptReply::Call {
                id: "call-ro".to_string(),
                tool: "acknowledge_incident".to_string(),
                args: json_obj(json!({ "incidentId": incident_id.to_string() })),
            },
            ScriptReply::Answer("Cannot act in read-only mode.".to_string()),
            // Turn 5 (Member blocked on CreateIncidentInternalNote, AskForApproval): refused BEFORE approval card!
            ScriptReply::Call {
                id: "call-rbac-block".to_string(),
                tool: "create_incident_note".to_string(),
                args: json_obj(json!({
                    "incidentId": incident_id.to_string(),
                    "note": "Unauthorized note attempt"
                })),
            },
            ScriptReply::Answer("Your team blocks creating incident notes.".to_string()),
            // Turn 6 (Member lacking EditDataSecurityIssue, AskForApproval): refused BEFORE approval card!
            ScriptReply::Call {
                id: "call-rbac-perm".to_string(),
                tool: "change_data_security_issue".to_string(),
                args: json_obj(json!({
                    "dataSecurityIssueId": ds_issue_id.to_string(),
                    "change": "reopen"
                })),
            },
            ScriptReply::Answer("You lack permission to edit Data Security issues.".to_string()),
        ],
    )
    .await?;

    // Seed incident + DataStore + resolved DataSecurityIssue.
    let state_open = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', $3, '#dc2626', 1, TRUE, FALSE)"#,
    )
    .bind(state_open)
    .bind(h.project)
    .bind(format!("open-{state_open}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#,
    )
    .bind(sev_id)
    .bind(h.project)
    .bind(format!("sev-{sev_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt")
           VALUES ($1, 1, $2, 'Cache outage', $3, $4, $5, NOW())"#,
    )
    .bind(incident_id)
    .bind(h.project)
    .bind(format!("inc-{incident_id}"))
    .bind(state_open)
    .bind(sev_id)
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind, environment, sensitivity, exposure, "isArchived")
           VALUES ($1, 1, $2, 'prod-db', $3, 'Postgres', 'Production', 'High', 'Internal', FALSE)"#,
    )
    .bind(store_id)
    .bind(h.project)
    .bind(format!("store-{store_id}"))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSecurityIssue" ("_id", version, "projectId", "dataStoreId", "issueKey", "checkId", title, severity, status)
           VALUES ($1, 1, $2, $3, $4, 'public-access', 'Store exposed', 'High', 'Resolved')"#,
    )
    .bind(ds_issue_id)
    .bind(h.project)
    .bind(store_id)
    .bind(format!("issue-{ds_issue_id}"))
    .execute(&h.pool)
    .await?;

    // Turn 1: AutoRun runs create_incident_note immediately without pausing.
    let (_conv1, msg1, run1) = h
        .ask_as(h.owner, "Add a note right away.", "AutoRun")
        .await?;
    assert_eq!(h.wait_run_status(run1, "Completed").await?, "Completed");
    let actions1 = h.tool_actions_of(msg1).await?;
    assert_eq!(actions1.len(), 1, "{actions1:?}");
    assert_eq!(actions1[0]["status"], "Executed");
    assert_eq!(actions1[0]["requiresApproval"], false);
    let auto_note: Option<String> =
        sqlx::query_scalar(r#"SELECT "note" FROM "IncidentInternalNote" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_optional(&h.pool)
            .await?;
    assert_eq!(
        auto_note.as_deref(),
        Some("Auto-run note saved immediately.")
    );

    // Turn 2: AutoRun runs change_data_security_issue(reopen) immediately without pausing.
    let (_conv2, _msg2, run2) = h.ask_as(h.owner, "Reopen the issue.", "AutoRun").await?;
    assert_eq!(h.wait_run_status(run2, "Completed").await?, "Completed");
    let reopened_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(ds_issue_id)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(reopened_status, "Open");

    // Turn 3: AutoRun STILL pauses for change_data_security_issue(accept-risk) (always-ask)!
    let (conv3, msg3, run3) = h
        .ask_as(h.owner, "Accept the risk on this issue.", "AutoRun")
        .await?;
    assert_eq!(
        h.wait_run_status(run3, "WaitingForApproval").await?,
        "WaitingForApproval"
    );
    let still_open: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(ds_issue_id)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(
        still_open, "Open",
        "must not mutate before explicit approval"
    );
    // The card names the issue and its store, and says what accepting the risk changes.
    let actions3 = h.tool_actions_of(msg3).await?;
    assert_eq!(actions3.len(), 1, "{actions3:?}");
    assert_eq!(actions3[0]["status"], "Pending");
    assert_eq!(
        actions3[0]["title"],
        "Accept the risk of Store exposed on prod-db"
    );
    assert_eq!(
        actions3[0]["words"]["effects"]["changes"][0]["template"],
        "The issue stops counting as open.",
        "{actions3:?}"
    );
    let (status, reply) = h
        .post_as(
            h.owner,
            "respond-to-approval",
            json!({
                "conversationId": conv3.to_string(),
                "assistantMessageId": msg3.to_string(),
                "approved": true,
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(h.wait_run_status(run3, "Completed").await?, "Completed");
    let accepted_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(ds_issue_id)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(accepted_status, "Accepted");

    // Turn 4: ReadOnly offers zero write tools and refuses forced calls with READ_ONLY_TOLD_MODEL.
    let (_conv4, msg4, run4) = h
        .ask_as(h.owner, "Acknowledge incident.", "ReadOnly")
        .await?;
    assert_eq!(h.wait_run_status(run4, "Completed").await?, "Completed");
    let actions4 = h.tool_actions_of(msg4).await?;
    assert_eq!(actions4.len(), 1, "{actions4:?}");
    assert_eq!(actions4[0]["status"], "Denied");
    let chat_calls = h.llm.chat_calls();
    let ro_first_call = chat_calls
        .iter()
        .rev()
        .nth(1)
        .ok_or("missing ReadOnly first LLM call")?;
    let ro_tool_names: Vec<&str> = ro_first_call
        .tools
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert!(
        !ro_tool_names.contains(&"acknowledge_incident"),
        "ReadOnly must not offer operational write tools"
    );
    let ro_second_call = chat_calls
        .last()
        .ok_or("missing ReadOnly second LLM call")?;
    let ro_tool_reply = ro_second_call
        .messages
        .last()
        .map(|m| m.content.as_str())
        .unwrap_or_default();
    assert!(
        ro_tool_reply.contains(READ_ONLY_TOLD_MODEL),
        "expected READ_ONLY_TOLD_MODEL, got: {ro_tool_reply}"
    );

    // Turn 5: Member with TeamBlock on CreateIncidentInternalNote is refused BEFORE any approval card.
    let (_conv5, msg5, run5) = h
        .ask_as(h.viewer, "Add an internal note.", "AskForApproval")
        .await?;
    assert_eq!(h.wait_run_status(run5, "Completed").await?, "Completed");
    let actions5 = h.tool_actions_of(msg5).await?;
    assert!(
        actions5.is_empty(),
        "Blocked member must be refused before any approval card is shown: {actions5:?}"
    );
    let refusal_summary: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent"
           WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed'"#,
    )
    .bind(run5)
    .fetch_optional(&h.pool)
    .await?;
    assert_eq!(
        refusal_summary
            .as_ref()
            .and_then(|v| v.get("refusal"))
            .and_then(Value::as_str),
        Some("TeamBlock"),
        "{refusal_summary:?}"
    );
    let note_count_after_viewer: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        note_count_after_viewer, 1,
        "blocked member must create zero new notes"
    );

    // Turn 6: Member lacking EditDataSecurityIssue is refused BEFORE any approval card with Permission.
    let (_conv6, msg6, run6) = h
        .ask_as(
            h.viewer,
            "Reopen the Data Security issue.",
            "AskForApproval",
        )
        .await?;
    assert_eq!(h.wait_run_status(run6, "Completed").await?, "Completed");
    let actions6 = h.tool_actions_of(msg6).await?;
    assert!(
        actions6.is_empty(),
        "Member lacking EditDataSecurityIssue must be refused before any card: {actions6:?}"
    );
    let refusal_summary_6: Option<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent"
           WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed'"#,
    )
    .bind(run6)
    .fetch_optional(&h.pool)
    .await?;
    assert_eq!(
        refusal_summary_6
            .as_ref()
            .and_then(|v| v.get("refusal"))
            .and_then(Value::as_str),
        Some("Permission"),
        "{refusal_summary_6:?}"
    );
    let still_accepted: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityIssue" WHERE "_id" = $1"#)
            .bind(ds_issue_id)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(still_accepted, "Accepted");

    Ok(())
}
