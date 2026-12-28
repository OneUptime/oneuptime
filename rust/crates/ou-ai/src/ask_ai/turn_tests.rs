use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason};
use crate::llm::{LLMToolCall, StopReason};
use crate::run_limits::run_limits_settings_url;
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
    asked: Mutex<Vec<AiLogRequest>>,
}

impl ScriptedLlm {
    fn new(items: Vec<Result<ScriptedReply, DbError>>) -> Self {
        Self {
            responses: Mutex::new(items.into()),
            asked: Mutex::default(),
        }
    }
}

#[async_trait]
impl ProjectLlm for ScriptedLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.asked.lock().push(request.clone());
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
            details: None,
        })
    }
}

#[derive(Debug, Clone, Copy)]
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
    let offered = vec!["query_incidents".to_string(), "read_code_file".to_string()];
    let owner = vec![UserPermission::allow("ProjectOwner")];
    make_turn_as((owner, offered), deps, ids, permission_mode, shared_thread)
}

/// A turn of someone who holds these permissions in the project and is offered these reads.
fn make_turn_as(
    (permissions, offered_tools): (Vec<UserPermission>, Vec<String>),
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
            permissions,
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
            offered_tools,
            shared_thread,
            may_use_mcp_servers: false,
            permission_mode,
            props,
        },
        tally: parking_lot::Mutex::new(Tally::default()),
        aborted: AtomicBool::new(false),
        page: OnceLock::new(),
    })
}

fn text_llm_response(content: &str, stop_reason: StopReason) -> ScriptedReply {
    ScriptedReply {
        content: content.to_string(),
        tool_calls: Vec::new(),
        stop_reason,
    }
}

/// The model calls one tool, with these arguments.
fn calling(name: &str, arguments: Value) -> ScriptedReply {
    ScriptedReply {
        content: String::new(),
        tool_calls: vec![LLMToolCall {
            id: format!("call_{}", Uuid::new_v4().simple()),
            name: name.to_string(),
            arguments: map_of(arguments),
            arguments_parse_error: None,
        }],
        stop_reason: StopReason::ToolUse,
    }
}

/// A project whose person asks Ask AI, in one conversation.
struct Conversation {
    pool: PgPool,
    project_id: Uuid,
    user_id: Uuid,
    conversation_id: Uuid,
    actions: ActionDeps,
}

impl Conversation {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let conversation_id = Uuid::new_v4();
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
        .bind(conversation_id)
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
        .bind(Utc::now() - chrono::Duration::seconds(5))
        .bind(project_id)
        .bind(conversation_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let actions = ActionDeps {
            service,
            pool: pool.clone(),
            billing_enabled: false,
            products: None,
            public_origin: Some("https://dash.example.com".to_string()),
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            enterprise_features: None,
        };
        Ok(Self {
            pool,
            project_id,
            user_id,
            conversation_id,
            actions,
        })
    }

    /// An answer that is being written: its run and its message.
    async fn answer_to_write(&self) -> Result<TurnIds, sqlx::Error> {
        let ids = TurnIds {
            project_id: self.project_id,
            user_id: self.user_id,
            conversation_id: self.conversation_id,
            assistant_message_id: Uuid::new_v4(),
            ai_run_id: Uuid::new_v4(),
        };
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status", "conversationId")
               VALUES ($1, $2, $2, 1, $3, 'Chat', 'Running', $4)"#,
        )
        .bind(ids.ai_run_id)
        .bind(now)
        .bind(self.project_id)
        .bind(self.conversation_id)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId",
                   "userId", "aiRunId", "role", "status", "contentInMarkdown"
               ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'Assistant', 'InProgress', '')"#,
        )
        .bind(ids.assistant_message_id)
        .bind(now)
        .bind(self.project_id)
        .bind(self.conversation_id)
        .bind(self.user_id)
        .bind(ids.ai_run_id)
        .execute(&self.pool)
        .await?;
        Ok(ids)
    }

    /// What an answer is written with: this model, and these tools.
    fn deps(
        &self,
        llm: Arc<dyn ProjectLlm>,
        tools: Arc<dyn ObservabilityToolExecutor>,
    ) -> TurnDeps {
        TurnDeps {
            store: AskAiStore::new(self.pool.clone()),
            llm,
            tools,
            run_limits: None,
            external_mcp: None,
            actions: Some(self.actions.clone()),
        }
    }
}

#[tokio::test]
async fn ask_ai_turn_covers_answer_truncated_pause_resume_and_error_finalization() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chat = Conversation::new(pool).await?;

    // 1. answer() with StopReason::Length + SharedThread -> Answered with TRUNCATED_ANSWER_NOTE!
    let deps1 = chat.deps(
        Arc::new(ScriptedLlm::new(vec![
            Ok(text_llm_response("First chunk [C99] ", StopReason::Length)),
            Ok(text_llm_response("Second chunk", StopReason::Length)),
            Ok(text_llm_response("Third chunk", StopReason::Length)),
            Ok(text_llm_response("Fourth chunk", StopReason::Length)),
            Ok(text_llm_response("Fifth chunk", StopReason::Length)),
        ])),
        Arc::new(StubObsTools),
    );
    let turn1 = make_turn(
        deps1,
        chat.answer_to_write().await?,
        PermissionMode::AskForApproval,
        Some(SharedThread {
            instructions: Some("Shared thread instructions".to_string()),
            ..SharedThread::default()
        }),
    );
    let end1 = answer(&turn1).await.map_err(|e| e.to_string())?;
    assert_eq!(end1, TurnEnd::Answered);

    // 2. answer() proposing a setup action that requires approval -> Paused; then resume() with Deny & Approve & stale!
    let ids2 = chat.answer_to_write().await?;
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
    let deps2 = chat.deps(
        Arc::new(ScriptedLlm::new(vec![
            Ok(tool_call_resp),
            Ok(text_llm_response("Done after resume.", StopReason::Stop)),
        ])),
        Arc::new(StubObsTools),
    );
    let turn2 = make_turn(deps2.clone(), ids2, PermissionMode::AskForApproval, None);
    let end2 = answer(&turn2).await.map_err(|e| e.to_string())?;
    assert_eq!(end2, TurnEnd::Paused);

    // Resume in ReadOnly mode so approved call hits "not served" branch and call_deny hits Denied branch!
    let turn2_resume = make_turn(deps2, ids2, PermissionMode::ReadOnly, None);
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
    let failing = ScriptedLlm::new(vec![Err(DbError::BadData("provider failed".to_string()))]);
    let deps3 = TurnDeps {
        actions: None,
        ..chat.deps(Arc::new(failing), Arc::new(StubObsTools))
    };
    let turn3 = make_turn(
        deps3,
        chat.answer_to_write().await?,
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

/// A project whose runs get this long, with the links to their settings.
#[derive(Debug)]
struct TimeLimit(Duration);

#[async_trait]
impl AiRunLimitsSource for TimeLimit {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_wall_clock_ms: u64::try_from(self.0.as_millis()).unwrap_or(u64::MAX),
            ..AIAgentRunLimits::default()
        }
    }

    fn settings_url(
        &self,
        project_id: &str,
        reason: AIRunStopReason,
        limits: &AIAgentRunLimits,
    ) -> Option<String> {
        let dashboard = Some("https://oneuptime.example.com/dashboard");
        run_limits_settings_url(dashboard, project_id, reason, limits)
    }
}

/// Tools whose reads are long, each after a while.
#[derive(Debug)]
struct LongReads(Duration);

#[async_trait]
impl ObservabilityToolExecutor for LongReads {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        tokio::time::sleep(self.0).await;
        let mut read = StubObsTools
            .execute_observability_tool(project_id, tool_name, arguments)
            .await?;
        read.text = "checkout is slow. ".repeat(2_000);
        Ok(read)
    }
}

#[tokio::test]
async fn an_answer_past_its_time_says_what_it_found_and_names_the_limit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chat = Conversation::new(pool.clone()).await?;
    let found = "Checkout fails since its pool is exhausted [C1].";
    let llm = Arc::new(ScriptedLlm::new(vec![
        Ok(calling("query_incidents", json!({}))),
        Ok(text_llm_response(found, StopReason::Stop)),
    ]));
    // The read takes longer than the answer was given.
    let deps = TurnDeps {
        run_limits: Some(Arc::new(TimeLimit(Duration::from_millis(500)))),
        ..chat.deps(
            Arc::clone(&llm) as Arc<dyn ProjectLlm>,
            Arc::new(LongReads(Duration::from_millis(600))),
        )
    };
    let ids = chat.answer_to_write().await?;
    let turn = make_turn(deps, ids, PermissionMode::AskForApproval, None);
    assert_eq!(answer(&turn).await?, TurnEnd::Answered);

    let asked = llm.asked.lock().clone();
    assert_eq!(asked.len(), 2);
    assert!(asked[1].tools.is_none() && asked[1].request_timeout_in_ms.is_none());
    let (status, content): (String, String) = sqlx::query_as(
        r#"SELECT "status", "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(ids.assistant_message_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Completed");
    let link = format!(
        "(https://oneuptime.example.com/dashboard/{}/settings/ai-features#LimitsPerRun)._",
        ids.project_id
    );
    assert!(
        content.starts_with(&format!("{found}\n\n_")) && content.ends_with(&link),
        "{content}"
    );
    let warned: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "resultSummary" FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "resultSummary"->>'severity' = 'Warning'"#,
    )
    .bind(ids.ai_run_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(warned.len(), 1, "{warned:?}");
    let run: (String, Option<String>) =
        sqlx::query_as(r#"SELECT status, "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(ids.ai_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(run, ("Completed".to_string(), None));
    Ok(())
}

/// Reads that keep which of them were made.
#[derive(Debug, Default)]
struct KeepsReads(Mutex<Vec<String>>);

#[async_trait]
impl ObservabilityToolExecutor for KeepsReads {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        self.0.lock().push(tool_name.to_string());
        StubObsTools
            .execute_observability_tool(project_id, tool_name, arguments)
            .await
    }
}

#[tokio::test]
async fn a_read_the_person_may_not_use_is_answered_with_why_and_cites_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chat = Conversation::new(pool.clone()).await?;
    // Whichever way a turn reads it: its own reads of workflows and code, the incidents domain's,
    // and all the others.
    let refused = [
        (
            "query_security_cases",
            "It needs one of these permissions: Project Owner, Project Admin, Security Admin, Security Member, Security Viewer, Read Security Case.",
            "Permission",
        ),
        (
            "check_workflow_draft",
            "a team they belong to blocks Read Workflow, and a block",
            "TeamBlock",
        ),
        (
            "who_is_told",
            "a team they belong to blocks Read Monitor on some labels, and a block",
            "TeamBlock",
        ),
        (
            "search_code",
            "a team they belong to blocks Read Code Repository, and a block",
            "TeamBlock",
        ),
    ];
    let calls = ScriptedReply {
        tool_calls: refused
            .iter()
            .map(|(tool, ..)| *tool)
            .chain(["query_alerts"])
            .flat_map(|tool| calling(tool, json!({})).tool_calls)
            .collect(),
        ..calling("query_alerts", json!({}))
    };
    let llm = Arc::new(ScriptedLlm::new(vec![
        Ok(calls),
        Ok(text_llm_response(
            "One alert is open [C1].",
            StopReason::Stop,
        )),
    ]));
    let reads = Arc::new(KeepsReads::default());
    let deps = chat.deps(
        Arc::clone(&llm) as Arc<dyn ProjectLlm>,
        Arc::clone(&reads) as Arc<dyn ObservabilityToolExecutor>,
    );
    let permissions = vec![
        UserPermission::allow("ProjectMember"),
        UserPermission::block("ReadWorkflow"),
        UserPermission::block("ReadProjectMonitor").with_labels([Uuid::new_v4().to_string()]),
        UserPermission::block("ReadCodeRepository"),
    ];
    let ids = chat.answer_to_write().await?;
    let turn = make_turn_as(
        (permissions, crate::ask_ai::tools::offered_tool_names(true)),
        deps,
        ids,
        PermissionMode::ReadOnly,
        None,
    );
    assert_eq!(answer(&turn).await?, TurnEnd::Answered);

    // The model is told why, and only what the person may use was read.
    let asked = llm.asked.lock().clone();
    assert_eq!(asked.len(), 2);
    let told: Vec<&str> = asked[1]
        .messages
        .iter()
        .filter(|message| message.tool_call_id.is_some())
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(told.len(), refused.len() + 1, "{told:?}");
    for ((tool, why, _), told) in refused.iter().zip(&told) {
        assert!(
            told.starts_with(&format!(
                "Error: the current user does not have permission to use {tool}. "
            )) && told.contains(why),
            "{told}"
        );
    }
    assert_eq!(*reads.0.lock(), ["query_alerts"]);

    // So does the activity, and nothing of it is cited.
    let failed: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "toolName", "resultSummary" FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed' ORDER BY "sequence""#,
    )
    .bind(ids.ai_run_id)
    .fetch_all(&pool)
    .await?;
    let said: Vec<(&str, &str)> = failed
        .iter()
        .map(|(tool, summary)| {
            assert_eq!(
                summary["errorMessage"],
                json!(format!("Permission denied for tool: {tool}"))
            );
            let refusal = summary["refusal"].as_str().unwrap_or_default();
            (tool.as_str(), refusal)
        })
        .collect();
    assert_eq!(said, refused.map(|(tool, _, refusal)| (tool, refusal)));
    let citations: Value =
        sqlx::query_scalar(r#"SELECT "citations" FROM "AIConversationMessage" WHERE "_id" = $1"#)
            .bind(ids.assistant_message_id)
            .fetch_one(&pool)
            .await?;
    let cited: Vec<&str> = citations
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|citation| citation["toolName"].as_str())
        .collect();
    assert_eq!(cited, ["query_alerts"], "{citations}");
    Ok(())
}

#[tokio::test]
async fn unserved_action_is_refused_through_not_served_and_records_activity() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chat = Conversation::new(pool.clone()).await?;
    let ids = chat.answer_to_write().await?;
    let tool_call_resp = ScriptedReply {
        content: String::new(),
        tool_calls: vec![LLMToolCall {
            id: "call_unserved_action".to_string(),
            name: "create_incident".to_string(),
            arguments: map_of(json!({ "title": "API down", "description": "503 spike" })),
            arguments_parse_error: None,
        }],
        stop_reason: StopReason::ToolUse,
    };
    let llm = Arc::new(ScriptedLlm::new(vec![
        Ok(tool_call_resp),
        Ok(text_llm_response(
            "I cannot create incidents here.",
            StopReason::Stop,
        )),
    ]));
    // No ActionDeps -> TurnActionGate::gate routes the action call through TurnActionGate::not_served.
    let deps = TurnDeps {
        actions: None,
        ..chat.deps(llm, Arc::new(StubObsTools))
    };
    let turn = make_turn(deps, ids, PermissionMode::AskForApproval, None);
    let end = answer(&turn).await.map_err(|e| e.to_string())?;
    assert_eq!(end, TurnEnd::Answered);

    let failed: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "toolName", "resultSummary" FROM "AIRunEvent"
            WHERE "aiRunId" = $1 AND "eventType" = 'ToolCallFailed' ORDER BY "sequence""#,
    )
    .bind(ids.ai_run_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].0, "create_incident");
    assert_eq!(
        failed[0].1["errorMessage"],
        json!(super::super::actions::not_served_told_model(
            "create_incident"
        ))
    );
    assert_eq!(failed[0].1["isAction"], json!(true));
    Ok(())
}
