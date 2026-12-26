//! The Log of a task in Code (`/api/code-fix-run/logs`) from the calls its coding agent makes to
//! the model (`/api/ai-agent-data/llm-completion`), over live PostgreSQL: what each call keeps,
//! and who reads it.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::Router;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::*;
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::code_fix_agent_routes::{default_provider, post_json};
use crate::code_task_live::{harness, Harness, PROJ, REPLY_LOGIN, REPO_WEB, TASK_LOGIN};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ROUTE: &str = "/api/ai-agent-data/llm-completion";
const RUNNER: &str = "c0de0000-0000-4000-8000-0000000000f1";
const RUNNER_KEY: &str = "model-calls-runner-key-0123456789abcdef";
const SECRET: &str = "unit-test-encryption-secret-model-calls";

/// A model that gives these answers, one a call.
#[derive(Debug)]
struct ScriptedModel {
    answers: Mutex<VecDeque<LLMCompletionResponse>>,
}

#[async_trait]
impl LlmCompletionBackend for ScriptedModel {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.answers
            .lock()
            .pop_front()
            .ok_or_else(|| LlmError::Transport("no answer left".to_string()))
    }
}

/// An answer of `gpt-4o-mini` that asks to read the file `reads`, or for no tool.
fn answer(content: &str, reads: Option<&str>, stop_reason: StopReason) -> LLMCompletionResponse {
    LLMCompletionResponse {
        content: content.to_string(),
        tool_calls: reads.map(|path| {
            vec![LLMToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::Map::from_iter([("path".to_string(), json!(path))]),
                arguments_parse_error: None,
            }]
        }),
        stop_reason: Some(stop_reason),
        usage: Some(LLMUsage {
            prompt_tokens: 100,
            completion_tokens: 40,
            total_tokens: 140,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        }),
        model_name: Some("gpt-4o-mini".to_string()),
        reasoning: None,
    }
}

/// The routes a Runner works a task with, on the database of `h`: its project allows 5 model
/// calls a run, and its Runner has claimed the turn [`REPLY_LOGIN`].
async fn runner_routes(
    h: &Harness,
    answers: impl IntoIterator<Item = LLMCompletionResponse>,
) -> Result<Router, Box<dyn std::error::Error>> {
    let pool = &h.pool;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Project" SET "aiRunMaxModelCalls" = 5 WHERE "_id" = '{PROJ}';
           INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "isGlobalLlm", "isDefault")
           VALUES (gen_random_uuid(), 1, 'Global model', 'global-model-calls', 'OpenAI', 'gpt-4o-mini', true, true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-model-calls', '{key}', false, false, true, true);
           UPDATE "CodeRepository" SET "runnerId" = '{RUNNER}' WHERE "_id" = '{REPO_WEB}';
           UPDATE "AIRun" SET "aiAgentId" = '{RUNNER}', "startedAt" = now() - interval '1 minute'
           WHERE "_id" = '{REPLY_LOGIN}';"#,
        key = encrypt(RUNNER_KEY, SECRET),
    )))
    .execute(pool)
    .await?;

    let crud = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..ou_db_pg::PgServiceConfig::default()
        },
    ));
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(pool.clone(), crud));
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = ou_ai::billing::AiBilling::new(
        store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        false,
        None,
    );
    let model = Arc::new(ScriptedModel {
        answers: Mutex::new(answers.into_iter().collect()),
    });
    let service = Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        usage,
        billing.clone(),
        model.clone(),
    ));
    let state = AiState::with_pipeline_store(
        default_provider(),
        Arc::new(AIBillingService::new(
            Arc::new(LocalCacheBackend::new(64)),
            Arc::new(AlwaysSucceedCharger),
        )),
        model,
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(SECRET, None)),
    )
    .with_project_llm(service)
    .with_log_store(store.clone())
    .with_live_billing(billing, store);
    Ok(build_app_pipelines_router(Arc::new(state)))
}

/// A model call of the coding agent with the whole conversation, as the Runner sends it.
fn call(conversation: &[Value]) -> Value {
    json!({
        "aiAgentId": RUNNER,
        "aiAgentKey": RUNNER_KEY,
        "taskId": REPLY_LOGIN,
        "messages": conversation,
        "tools": [
            { "name": "read_file", "description": "Reads a file.", "inputSchema": { "type": "object" } }
        ]
    })
}

/// The turn's Log as the person of `token` reads it, and the model calls in it.
async fn read_log(
    h: &Harness,
    token: &str,
) -> Result<(Value, Vec<Value>), Box<dyn std::error::Error>> {
    let (status, log) = h
        .post(
            &format!("/code-fix-run/logs/{REPLY_LOGIN}"),
            token,
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{log}");
    let calls = log["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter(|event| event["eventType"] == json!("LlmCallCompleted"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Ok((log, calls))
}

#[tokio::test]
async fn pg_the_log_shows_each_model_call_once_and_its_text_to_owners_and_admins_alone(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let app = runner_routes(
        &h,
        [
            answer(
                "Let me read the form.",
                Some("src/admin/login.ts"),
                StopReason::ToolUse,
            ),
            answer("The form posts to the old", None, StopReason::Length),
        ],
    )
    .await?;

    let mut conversation = vec![
        json!({ "role": "system", "content": "You fix code." }),
        json!({ "role": "user", "content": "The admin one" }),
    ];
    let (status, reply) = post_json(&app, ROUTE, call(&conversation)).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    // The second call sends the conversation whole, the model's answer and the file it asked for
    // at its end. The file holds a character that PostgreSQL does not keep in JSON.
    conversation.extend([
        json!({ "role": "assistant", "content": "Let me read the form.", "toolCalls": reply["toolCalls"] }),
        json!({ "role": "tool", "toolCallId": "call_1", "content": "function login() {\0}" }),
    ]);
    let (status, reply) = post_json(&app, ROUTE, call(&conversation)).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");

    let (log, calls) = read_log(&h, &h.owner).await?;
    assert_eq!(calls.len(), 2, "{log}");
    assert_eq!(
        calls[0]["resultSummary"]["message"],
        json!("LLM call 1 of 5 — requested 1 tool call(s)")
    );
    assert_eq!(
        calls[1]["resultSummary"]["message"],
        json!("LLM call 2 of 5 — returned a final answer")
    );
    assert!(calls
        .iter()
        .all(|call| call["resultSummary"]["durationInMs"].is_u64()));
    assert_eq!(
        calls[0]["contentPayload"],
        json!({
            "requestMessages": [
                { "role": "system", "content": "You fix code." },
                { "role": "user", "content": "The admin one" },
            ],
            "responseContent": "Let me read the form.",
            "responseToolCalls": [
                { "id": "call_1", "name": "read_file", "arguments": { "path": "src/admin/login.ts" } }
            ],
            "modelName": "gpt-4o-mini",
            "stopReason": "tool_use",
            "completionTokens": 40,
            "totalTokens": 140,
        })
    );
    // Only what the first call did not send, and an answer cut at its limit says so.
    assert_eq!(
        calls[1]["contentPayload"],
        json!({
            "requestMessages": [
                { "role": "tool", "content": "function login() {\u{FFFD}}" },
            ],
            "responseContent": "The form posts to the old",
            "responseToolCalls": [],
            "modelName": "gpt-4o-mini",
            "stopReason": "length",
            "completionTokens": 40,
            "totalTokens": 140,
        })
    );

    // A member reads the same steps without the text.
    let (log, calls) = read_log(&h, &h.member).await?;
    assert_eq!(calls.len(), 2, "{log}");
    assert!(calls
        .iter()
        .all(|call| call.get("contentPayload").is_none()));
    for text in ["function login", "The admin one", "Let me read the form"] {
        assert!(!log["events"].to_string().contains(text), "{log}");
    }
    // The AI Logs hold the calls, and none of the text.
    let ai_logs: Vec<String> = sqlx::query_scalar(
        r#"SELECT to_jsonb(l)::text FROM "LlmLog" l WHERE "aiRunId" = $1::uuid"#,
    )
    .bind(REPLY_LOGIN)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(ai_logs.len(), 2);
    for text in ["function login", "The admin one", "Let me read the form"] {
        assert!(ai_logs.iter().all(|log| !log.contains(text)), "{ai_logs:?}");
    }
    // They are no steps of the task's conversation.
    let (status, turn) = h
        .post(
            &format!("/code-task/progress/{TASK_LOGIN}"),
            &h.owner,
            json!({ "runId": REPLY_LOGIN }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{turn}");
    assert_eq!(turn["steps"].as_array().map(Vec::len), Some(2), "{turn}");
    Ok(())
}

#[tokio::test]
async fn pg_the_coding_agent_has_its_answer_though_the_log_cannot_keep_the_call() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let app = runner_routes(&h, [answer("Done.", None, StopReason::Stop)]).await?;
    sqlx::raw_sql(
        r#"ALTER TABLE "AIRunEvent" ADD CONSTRAINT "no_model_calls"
           CHECK ("eventType" <> 'LlmCallCompleted') NOT VALID"#,
    )
    .execute(&h.pool)
    .await?;
    let conversation = [json!({ "role": "user", "content": "The admin one" })];
    let (status, reply) = post_json(&app, ROUTE, call(&conversation)).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["content"], json!("Done."));
    assert_eq!(reply["limits"]["modelCallsUsed"], json!(1));
    let (log, calls) = read_log(&h, &h.owner).await?;
    assert!(calls.is_empty(), "{log}");
    Ok(())
}
