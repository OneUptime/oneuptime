//! A whole code agent run (`InHouseCodeAgent::run`) against Node's
//! (`packages/Runner/CodeAgents/InHouseCodeAgent.ts`).

use async_trait::async_trait;
use ou_runbook::{
    CodeAgentError, CodeAgentServer, CodeFixTaskContext, CodeFixTaskType, InHouseCodeAgent,
    LlmCompletionResponse, LlmMessage, LlmToolCall, LlmToolDefinition, OpenPullRequestRequest,
    RunnerSandboxConfig, RunnerSandboxDriver, SecretRedactor,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A OneUptime that answers each completion with the next scripted reply (then with
/// a reply asking for no tool), and records what it was sent.
#[derive(Debug, Default)]
struct ScriptedServer {
    replies: Mutex<VecDeque<LlmCompletionResponse>>,
    sent: Mutex<Vec<Vec<LlmMessage>>>,
    opened: Mutex<Vec<OpenPullRequestRequest>>,
}

impl ScriptedServer {
    fn replying(replies: impl IntoIterator<Item = LlmCompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Self::default()
        })
    }
}

#[async_trait]
impl CodeAgentServer for ScriptedServer {
    async fn llm_completion(
        &self,
        _task_id: &str,
        messages: &[LlmMessage],
        _tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.sent.lock().push(messages.to_vec());
        let next = self.replies.lock().pop_front();
        Ok(next.unwrap_or(LlmCompletionResponse {
            limits: None,
            content: "Done.".to_string(),
            tool_calls: Vec::new(),
        }))
    }

    async fn run_telemetry_tool(
        &self,
        _task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<String, CodeAgentError> {
        if tool_name == "get_broken_metric" {
            return Err(CodeAgentError::BackendError("metrics are down".to_string()));
        }
        Ok(format!("{tool_name} {arguments}"))
    }

    async fn open_pull_request(
        &self,
        req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        self.opened.lock().push(req.clone());
        Ok("https://git.example/pr/1".to_string())
    }
}

fn context(task_type: CodeFixTaskType) -> CodeFixTaskContext {
    CodeFixTaskContext {
        task_id: "task-1".to_string(),
        task_type,
        code_repository_id: "repo-1".to_string(),
        base_branch: "main".to_string(),
        subject_title: "Checkout fails".to_string(),
        analysis_markdown: "The total is wrong.".to_string(),
        subject_is_private: false,
        memory_brief: None,
        setup_command: None,
        build_command: None,
        test_command: None,
    }
}

fn agent(server: Arc<ScriptedServer>) -> InHouseCodeAgent {
    InHouseCodeAgent::new(
        server,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
}

#[tokio::test]
async fn build_verification_runs_with_the_runners_environment() -> TestResult {
    // As a command the model runs: the Runner's environment less its own settings
    // (Node's BuildVerification uses getCodeFixCommandEnvironment). Each test runs in
    // a process of its own, so this stays here.
    std::env::set_var("CODE_AGENT_PROBE", "visible");
    let workspace = TempDir::new()?;
    let ctx = CodeFixTaskContext {
        test_command: Some("test \"$CODE_AGENT_PROBE\" = visible".to_string()),
        ..context(CodeFixTaskType::FixException)
    };
    let verification = agent(ScriptedServer::replying([]))
        .verify_with_repairs(&ctx, workspace.path(), "Fix it")
        .await;
    assert_eq!(
        verification.status.as_str(),
        "Passed",
        "{:?}",
        verification.output_tail
    );
    Ok(())
}

#[tokio::test]
async fn a_telemetry_tool_answers_through_the_server() -> TestResult {
    let server = ScriptedServer::replying([LlmCompletionResponse {
        limits: None,
        content: "Looking at production.".to_string(),
        tool_calls: vec![
            LlmToolCall {
                id: "t1".to_string(),
                name: "get_recent_logs".to_string(),
                arguments: json!({ "service": "api" }),
            },
            LlmToolCall {
                id: "t2".to_string(),
                name: "get_broken_metric".to_string(),
                arguments: json!({}),
            },
        ],
    }]);
    let workspace = TempDir::new()?;
    // A blank setup command is no step to run.
    let ctx = CodeFixTaskContext {
        setup_command: Some("  ".to_string()),
        ..context(CodeFixTaskType::FixException)
    };
    let outcome = agent(server.clone())
        .run(&ctx, workspace.path(), "oneuptime/fix", false)
        .await?;
    let answers: Vec<String> = server
        .sent
        .lock()
        .get(1)
        .map(|turn| {
            turn.iter()
                .filter(|message| message.role == "tool")
                .map(|message| message.content.clone())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        answers,
        [
            "get_recent_logs {\"service\":\"api\"}",
            "backend API error: metrics are down"
        ]
    );
    // The run builds nothing itself; with no command but a blank one, verification is
    // skipped and says why.
    assert!(outcome.build_verification.is_none());
    let verification = agent(ScriptedServer::replying([]))
        .verify_with_repairs(&ctx, workspace.path(), "Fix it")
        .await;
    assert_eq!(verification.status.as_str(), "Skipped");
    assert_eq!(
        verification.summary,
        ou_runbook::NO_COMMANDS_VERIFICATION_SUMMARY
    );
    Ok(())
}
