use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::llm::{LLMToolCall, StopReason};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{LlmLogRecord, LlmLogStatus};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct ScriptedReply {
    content: String,
    tool_calls: Vec<LLMToolCall>,
    stop_reason: StopReason,
}

#[derive(Debug)]
struct ScriptedLlm {
    responses: Mutex<VecDeque<Result<ScriptedReply, DbError>>>,
}

impl ScriptedLlm {
    fn new(items: Vec<Result<ScriptedReply, DbError>>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
        }
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let next = self
            .responses
            .lock()
            .pop_front()
            .unwrap_or_else(|| Err(DbError::BadData("no scripted response".to_string())));
        match next {
            Ok(reply) => Ok(AiLogResponse {
                content: reply.content,
                tool_calls: (!reply.tool_calls.is_empty()).then_some(reply.tool_calls),
                stop_reason: Some(reply.stop_reason),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
            }),
            Err(err) => Err(err),
        }
    }
}

#[derive(Debug)]
struct StubObsTools;

#[async_trait]
impl ObservabilityToolExecutor for StubObsTools {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Ok(ToolExecutionOutcome {
            success: true,
            text: format!("result of {tool_name}"),
            row_count: Some(1),
            error_message: None,
        })
    }
}

struct TurnIds {
    project_id: Uuid,
    user_id: Uuid,
    conversation_id: Uuid,
    assistant_message_id: Uuid,
    ai_run_id: Uuid,
}

fn make_turn(
    deps: TurnDeps,
    ids: TurnIds,
    permission_mode: PermissionMode,
    shared_thread: Option<SharedThread>,
) -> Arc<Turn> {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(ids.project_id.to_string()),
        user_id: Some(ids.user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        ids.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    Arc::new(Turn {
        deps,
        request: TurnRequest {
            project_id: ids.project_id,
            user_id: ids.user_id,
            conversation_id: ids.conversation_id,
            assistant_message_id: ids.assistant_message_id,
            ai_run_id: ids.ai_run_id,
            llm_provider_id: None,
            page_context: RequestedPageContext::Keep,
            language: Some("en"),
            timezone: Some("UTC".to_string()),
            offered_tools: vec!["query_incidents".to_string()],
            shared_thread,
            may_use_mcp_servers: false,
            permission_mode,
            props,
        },
        tally: parking_lot::Mutex::new(Tally::default()),
        aborted: AtomicBool::new(false),
    })
}

fn text_llm_response(content: &str, stop_reason: StopReason) -> ScriptedReply {
    ScriptedReply {
        content: content.to_string(),
        tool_calls: Vec::new(),
        stop_reason,
    }
}

#[tokio::test]
async fn ask_ai_turn_covers_answer_truncated_pause_resume_and_error_finalization() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let conv_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'TurnProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("turn-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, 'turn@acme.com', 'Turn', 'turn')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title", "permissionMode")
           VALUES ($1, 1, $2, $3, 'Turn Chat', 'Act')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Seed a prior user message in conversation history
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId",
               "userId", "role", "status", "contentInMarkdown"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'User', 'Completed', 'Check billing service')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - chrono::Duration::seconds(5))
    .bind(project_id)
    .bind(conv_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let insert_run_and_msg = |pool: sqlx::PgPool, status: &'static str| async move {
        let rid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status", "conversationId")
               VALUES ($1, $2, $2, 1, $3, 'Chat', $4, $5)"#,
        )
        .bind(rid)
        .bind(now)
        .bind(project_id)
        .bind(status)
        .bind(conv_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId",
                   "userId", "aiRunId", "role", "status", "contentInMarkdown"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'Assistant', 'Streaming', '')"#,
        )
        .bind(mid)
        .bind(now)
        .bind(project_id)
        .bind(conv_id)
        .bind(user_id)
        .bind(rid)
        .execute(&pool)
        .await?;
        Ok::<(Uuid, Uuid), sqlx::Error>((rid, mid))
    };

    let store = AskAiStore::new(pool.clone());
    let action_deps = ActionDeps {
        service: Arc::clone(&db),
        pool: pool.clone(),
        billing_enabled: false,
        products: None,
        public_origin: Some("https://dash.example.com".to_string()),
        plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    };

    // 1. answer() with StopReason::Length + SharedThread -> Answered with TRUNCATED_ANSWER_NOTE!
    let (run1, msg1) = insert_run_and_msg(pool.clone(), "Running").await?;
    let deps1 = TurnDeps {
        store: store.clone(),
        llm: Arc::new(ScriptedLlm::new(vec![
            Ok(text_llm_response("First chunk [C99] ", StopReason::Length)),
            Ok(text_llm_response("Second chunk", StopReason::Length)),
            Ok(text_llm_response("Third chunk", StopReason::Length)),
            Ok(text_llm_response("Fourth chunk", StopReason::Length)),
            Ok(text_llm_response("Fifth chunk", StopReason::Length)),
        ])),
        tools: Arc::new(StubObsTools),
        run_limits: None,
        external_mcp: None,
        actions: Some(action_deps.clone()),
    };
    let turn1 = make_turn(
        deps1,
        TurnIds {
            project_id,
            user_id,
            conversation_id: conv_id,
            assistant_message_id: msg1,
            ai_run_id: run1,
        },
        PermissionMode::AskForApproval,
        Some(SharedThread {
            instructions: Some("Shared thread instructions".to_string()),
            ai_context_rules: Vec::new(),
        }),
    );
    let end1 = answer(&turn1).await.map_err(|e| e.to_string())?;
    assert_eq!(end1, TurnEnd::Answered);

    // 2. answer() proposing a setup action that requires approval -> Paused; then resume() with Deny & Approve & stale!
    let (run2, msg2) = insert_run_and_msg(pool.clone(), "Running").await?;
    let tool_call_resp = ScriptedReply {
        content: String::new(),
        tool_calls: vec![
            LLMToolCall {
                id: "call_deny".to_string(),
                name: "create_incident".to_string(),
                arguments: map_of(json!({"title": "DB down", "description": "Pool exhausted"})),
                arguments_parse_error: None,
            },
            LLMToolCall {
                id: "call_not_served".to_string(),
                name: "create_incident".to_string(),
                arguments: map_of(json!({"title": "API down", "description": "503 spike"})),
                arguments_parse_error: None,
            },
        ],
        stop_reason: StopReason::ToolUse,
    };
    let deps2 = TurnDeps {
        store: store.clone(),
        llm: Arc::new(ScriptedLlm::new(vec![
            Ok(tool_call_resp),
            Ok(text_llm_response("Done after resume.", StopReason::Stop)),
        ])),
        tools: Arc::new(StubObsTools),
        run_limits: None,
        external_mcp: None,
        actions: Some(action_deps),
    };
    let turn2 = make_turn(
        deps2.clone(),
        TurnIds {
            project_id,
            user_id,
            conversation_id: conv_id,
            assistant_message_id: msg2,
            ai_run_id: run2,
        },
        PermissionMode::AskForApproval,
        None,
    );
    let end2 = answer(&turn2).await.map_err(|e| e.to_string())?;
    assert_eq!(end2, TurnEnd::Paused);

    // Resume in ReadOnly mode so approved call hits "not served" branch and call_deny hits Denied branch!
    let turn2_resume = make_turn(
        deps2.clone(),
        TurnIds {
            project_id,
            user_id,
            conversation_id: conv_id,
            assistant_message_id: msg2,
            ai_run_id: run2,
        },
        PermissionMode::ReadOnly,
        None,
    );
    let resumed_end = resume(
        &turn2_resume,
        &[
            ActionDecision {
                tool_call_id: "call_deny".to_string(),
                approved: false,
            },
            ActionDecision {
                tool_call_id: "call_not_served".to_string(),
                approved: true,
            },
        ],
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(resumed_end, TurnEnd::Answered);

    // Second resume on Completed run -> TakenByOthers!
    assert_eq!(
        resume(&turn2_resume, &[])
            .await
            .map_err(|e| e.to_string())?,
        TurnEnd::TakenByOthers
    );

    // 3. LLM error -> finalize_with_error writes error state cleanly!
    let (run3, msg3) = insert_run_and_msg(pool.clone(), "Running").await?;
    let deps3 = TurnDeps {
        store,
        llm: Arc::new(ScriptedLlm::new(vec![Err(DbError::BadData(
            "provider failed".to_string(),
        ))])),
        tools: Arc::new(StubObsTools),
        run_limits: None,
        external_mcp: None,
        actions: None,
    };
    let turn3 = make_turn(
        deps3,
        TurnIds {
            project_id,
            user_id,
            conversation_id: conv_id,
            assistant_message_id: msg3,
            ai_run_id: run3,
        },
        PermissionMode::ReadOnly,
        None,
    );
    let err_out = answer(&turn3).await;
    assert!(err_out.is_err());
    if let Err(msg) = err_out {
        finalize_with_error(&turn3, &msg).await;
    }

    Ok(())
}
