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
            offered_tools: vec!["query_incidents".to_string(), "read_code_file".to_string()],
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
            ai_context_rules: Vec::new(),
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
        let long = "checkout is slow. ".repeat(2_000);
        read.text = match tool_name {
            "read_code_file" => format!(
                "file: src/pool.rs\nrepository: acme/shop@fix/pool\nshowing lines 1-1 of 1\n\n1: {long}"
            ),
            _ => long,
        };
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

/// A long answer leaves out the oldest results it read: a file among them is no longer in front
/// of the model, and even in Auto-run a person looks at what it writes there.
#[tokio::test]
async fn a_file_a_long_answer_left_out_is_not_written_without_asking() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let chat = Conversation::new(pool.clone()).await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("version", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName")
           VALUES (1, $1, 'Shop', 'shop', 'acme', 'shop', 'GitHub', 'main')"#,
    )
    .bind(chat.project_id)
    .execute(&pool)
    .await?;
    let file = json!({ "filePath": "src/pool.rs", "branchName": "fix/pool" });
    let commit = json!({
        "branchName": "fix/pool",
        "commitMessage": "Give back connections",
        "changes": [{ "filePath": "src/pool.rs", "content": "fn give_back() {}" }],
    });
    let read = |at: usize| Ok(calling("query_incidents", json!({ "skip": at })));
    // (what it reads after the file, whether it reads the file again, whether it is asked about)
    for (reads, again, is_asked) in [(2, false, false), (9, false, true), (9, true, false)] {
        let mut script = vec![Ok(calling("read_code_file", file.clone()))];
        script.extend((0..reads).map(read));
        if again {
            script.push(Ok(calling("read_code_file", file.clone())));
        }
        script.push(Ok(calling("commit_code_to_branch", commit.clone())));
        script.push(Ok(text_llm_response("It is done.", StopReason::Stop)));
        let llm = Arc::new(ScriptedLlm::new(script));
        let deps = chat.deps(
            Arc::clone(&llm) as Arc<dyn ProjectLlm>,
            Arc::new(LongReads(Duration::ZERO)),
        );
        let ids = chat.answer_to_write().await?;
        let turn = make_turn(deps, ids, PermissionMode::AutoRun, None);
        let end = answer(&turn).await?;
        let actions: Value = sqlx::query_scalar(
            r#"SELECT "toolActions" FROM "AIConversationMessage" WHERE "_id" = $1"#,
        )
        .bind(ids.assistant_message_id)
        .fetch_one(&pool)
        .await?;
        let why = "Ask AI read src/pool.rs earlier in this answer and no longer has its text; review before approving.";
        assert_eq!(actions.to_string().contains(why), is_asked, "{actions}");
        let expected = if is_asked {
            TurnEnd::Paused
        } else {
            TurnEnd::Answered
        };
        assert_eq!(end, expected, "{reads} {again}: {actions}");
        if !is_asked {
            continue;
        }
        // Kept with the run while it waits: resumed, the file is still one it no longer has.
        let resumed = make_turn(
            chat.deps(llm, Arc::new(LongReads(Duration::ZERO))),
            ids,
            PermissionMode::AutoRun,
            None,
        );
        let state: Value =
            sqlx::query_scalar(r#"SELECT "pausedState" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(ids.ai_run_id)
                .fetch_one(&pool)
                .await?;
        assert!(restore_paused(&resumed, &state).is_some());
        let left_out: Vec<bool> = resumed
            .current_records_seen()
            .iter()
            .map(|seen| seen.from_left_out_result == Some(true))
            .collect();
        assert_eq!(left_out, [true]);
    }
    Ok(())
}
