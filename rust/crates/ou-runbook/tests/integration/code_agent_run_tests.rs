//! A whole code agent run (`InHouseCodeAgent::run`) against Node's
//! (`packages/Runner/CodeAgents/InHouseCodeAgent.ts`).

use async_trait::async_trait;
use ou_runbook::{
    CodeAgentError, CodeAgentServer, CodeFixTaskContext, CodeFixTaskType, InHouseCodeAgent,
    LlmCallOptions, LlmCompletionResponse, LlmMessage, LlmToolCall, LlmToolDefinition,
    OpenPullRequestRequest, RunnerSandboxConfig, RunnerSandboxDriver, SandboxNetworkPolicy,
    SandboxRuntimeMode, SecretRedactor, TelemetryService, TelemetryToolAnswer, TelemetryToolsOffer,
    WorkingCopy,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tempfile::TempDir;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A OneUptime that answers each completion with the next scripted reply (then with
/// a reply asking for no tool), and records what it was sent.
#[derive(Debug, Default)]
pub(super) struct ScriptedServer {
    replies: Mutex<VecDeque<LlmCompletionResponse>>,
    pub(super) sent: Mutex<Vec<Vec<LlmMessage>>>,
    /// The most tokens each call asked the model to write, as it was sent.
    max_tokens: Mutex<Vec<Option<u64>>>,
    opened: Mutex<Vec<OpenPullRequestRequest>>,
}

impl ScriptedServer {
    pub(super) fn replying(replies: impl IntoIterator<Item = LlmCompletionResponse>) -> Arc<Self> {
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
            context_window_tokens: None,
            content: "Done.".to_string(),
            tool_calls: Vec::new(),
        }))
    }

    async fn llm_completion_within(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
        options: LlmCallOptions,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.max_tokens.lock().push(options.max_tokens);
        self.llm_completion(task_id, messages, tools).await
    }

    async fn telemetry_tools(&self, _task_id: &str) -> Result<TelemetryToolsOffer, CodeAgentError> {
        let tool = |name: &str| LlmToolDefinition {
            name: name.to_string(),
            description: "Reads production.".to_string(),
            parameters: json!({ "type": "object", "properties": {} }),
        };
        Ok(TelemetryToolsOffer {
            tools: vec![tool("get_recent_logs"), tool("get_broken_metric")],
            services: vec![TelemetryService {
                id: "service-1".to_string(),
                name: "api".to_string(),
                path_in_repository: None,
            }],
            ..TelemetryToolsOffer::default()
        })
    }

    async fn run_telemetry_tool(
        &self,
        _task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<TelemetryToolAnswer, CodeAgentError> {
        if tool_name == "get_broken_metric" {
            return Err(CodeAgentError::Refused("metrics are down".to_string()));
        }
        Ok(TelemetryToolAnswer {
            output: format!("{tool_name} {arguments}"),
            ..TelemetryToolAnswer::default()
        })
    }

    async fn open_pull_request(
        &self,
        req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        self.opened.lock().push(req.clone());
        Ok("https://git.example/pr/1".to_string())
    }
}

pub(super) fn context(task_type: CodeFixTaskType) -> CodeFixTaskContext {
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

pub(super) fn agent(server: Arc<ScriptedServer>) -> InHouseCodeAgent {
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
    let copy = WorkingCopy::open(workspace.path()).await?;
    let ctx = CodeFixTaskContext {
        test_command: Some("test \"$CODE_AGENT_PROBE\" = visible".to_string()),
        ..context(CodeFixTaskType::FixException)
    };
    let verification = agent(ScriptedServer::replying([]))
        .verify_with_repairs(&ctx, &copy, "Fix it")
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
async fn only_the_setup_command_of_a_repository_gets_the_operators_network() -> TestResult {
    let dir = TempDir::new()?;
    let workspace = dir.path().join("workspace");
    fs::create_dir(&workspace)?;
    // A container engine that keeps what it is told to run.
    let (engine, told) = (dir.path().join("engine"), dir.path().join("told.txt"));
    fs::write(
        &engine,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", told.display()),
    )?;
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o755))?;
    let sandbox = RunnerSandboxDriver::new(RunnerSandboxConfig {
        mode: SandboxRuntimeMode::Docker,
        engine_binary: Some(engine.display().to_string()),
        network_policy: SandboxNetworkPolicy::AllowlistedEgress,
        egress_network: Some("ou-egress".to_string()),
        allowed_egress_hosts: vec!["registry.npmjs.org".to_string()],
        egress_proxy_url: Some("http://proxy.example.com:3128".to_string()),
        ..RunnerSandboxConfig::default()
    });
    let server = ScriptedServer::replying([LlmCompletionResponse {
        limits: None,
        context_window_tokens: None,
        content: String::new(),
        tool_calls: vec![LlmToolCall {
            id: "call-1".to_string(),
            name: "run_command".to_string(),
            arguments: json!({ "command": "npm run lint" }),
        }],
    }]);
    let agent = InHouseCodeAgent::new(server, sandbox, Arc::new(SecretRedactor::new()));
    let ctx = CodeFixTaskContext {
        setup_command: Some("npm ci".to_string()),
        build_command: Some("npm run build".to_string()),
        test_command: Some("npm test".to_string()),
        ..context(CodeFixTaskType::FixException)
    };
    let copy = WorkingCopy::open(&workspace).await?;
    agent.run(&ctx, &copy, "main", false).await?;
    agent.verify_with_repairs(&ctx, &copy, "Fix it").await;

    let told = fs::read_to_string(&told)?;
    for (command, gets_it) in [
        ("npm ci", true),
        ("npm run build", false),
        ("npm test", false),
        ("npm run lint", false),
    ] {
        let end = format!(" bash -c {command}");
        let runs: Vec<&str> = told.lines().filter(|run| run.ends_with(&end)).collect();
        assert!(!runs.is_empty(), "{command} did not run: {told}");
        for run in runs {
            assert_eq!(run.contains(" --network=ou-egress "), gets_it, "{run}");
            assert_eq!(run.contains(" --network=none "), !gets_it, "{run}");
            for says in [
                " ONEUPTIME_SANDBOX_ALLOWED_EGRESS_HOSTS=registry.npmjs.org ",
                " HTTP_PROXY=http://proxy.example.com:3128 ",
                " HTTPS_PROXY=http://proxy.example.com:3128 ",
                " http_proxy=http://proxy.example.com:3128 ",
                " https_proxy=http://proxy.example.com:3128 ",
                " NO_PROXY=localhost,127.0.0.1,::1,169.254.169.254 ",
                " no_proxy=localhost,127.0.0.1,::1,169.254.169.254 ",
            ] {
                assert_eq!(run.contains(says), gets_it, "{says}: {run}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_telemetry_tool_answers_through_the_server() -> TestResult {
    let server = ScriptedServer::replying([LlmCompletionResponse {
        limits: None,
        context_window_tokens: None,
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
    let copy = WorkingCopy::open(workspace.path()).await?;
    // A blank setup command is no step to run.
    let ctx = CodeFixTaskContext {
        setup_command: Some("  ".to_string()),
        ..context(CodeFixTaskType::FixException)
    };
    let outcome = agent(server.clone())
        .run(&ctx, &copy, "oneuptime/fix", false)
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
            "Error: metrics are down"
        ]
    );
    // The run builds nothing itself; with no command but a blank one, verification is
    // skipped and says why.
    assert!(outcome.build_verification.is_none());
    let verification = agent(ScriptedServer::replying([]))
        .verify_with_repairs(&ctx, &copy, "Fix it")
        .await;
    assert_eq!(verification.status.as_str(), "Skipped");
    assert_eq!(
        verification.summary,
        ou_runbook::NO_COMMANDS_VERIFICATION_SUMMARY
    );
    Ok(())
}

/// A reply asking for one production read whose answer is about `chars` long, saying the
/// model's window when `window` names one.
fn reading(id: &str, chars: usize, window: Option<u64>) -> LlmCompletionResponse {
    LlmCompletionResponse {
        limits: None,
        context_window_tokens: window,
        content: "Reading production.".to_string(),
        tool_calls: vec![LlmToolCall {
            id: id.to_string(),
            name: "get_recent_logs".to_string(),
            arguments: json!({ "service": "x".repeat(chars) }),
        }],
    }
}

#[tokio::test]
async fn a_model_with_a_small_window_is_asked_for_an_answer_that_fits_beside_the_prompt(
) -> TestResult {
    // The server says a 32,000-token window with its first answer; one of a million tokens
    // keeps the server's most for the answer.
    for (window, asked) in [(32_000, Some(8_000)), (1_000_000, None)] {
        let server = ScriptedServer::replying([reading("t1", 10, Some(window))]);
        let workspace = TempDir::new()?;
        agent(server.clone())
            .run(
                &context(CodeFixTaskType::FixException),
                &WorkingCopy::open(workspace.path()).await?,
                "oneuptime/fix",
                false,
            )
            .await?;
        // Before any window was said, the server's most.
        assert_eq!(*server.max_tokens.lock(), vec![None, asked], "{window}");
    }
    Ok(())
}

#[tokio::test]
async fn the_conversation_is_kept_under_what_the_models_window_holds() -> TestResult {
    // Three reads of about 20,000 characters each. Told a 32,000-token window, the agent keeps
    // the conversation under about 49,000 characters: by its fourth call the first read is cut
    // to its start and end, the newest rounds holding more than fits. Told none, it keeps the
    // default 300,000 and cuts nothing.
    for (window, left_out) in [(Some(32_000), true), (None, false)] {
        let server = ScriptedServer::replying([
            reading("t1", 20_000, window),
            reading("t2", 20_000, window),
            reading("t3", 20_000, window),
        ]);
        let workspace = TempDir::new()?;
        agent(server.clone())
            .run(
                &context(CodeFixTaskType::FixException),
                &WorkingCopy::open(workspace.path()).await?,
                "oneuptime/fix",
                false,
            )
            .await?;
        let first_read = server
            .sent
            .lock()
            .get(3)
            .and_then(|turn| turn.iter().find(|message| message.role == "tool").cloned())
            .map(|message| message.content)
            .unwrap_or_default();
        assert_eq!(
            first_read.contains(
                "characters of this result left out to keep this task within the model's context window"
            ),
            left_out,
            "{window:?}: {}",
            first_read.chars().take(80).collect::<String>()
        );
        // Its start stays: what the call was about.
        assert!(first_read.starts_with("get_recent_logs"), "{window:?}");
    }
    Ok(())
}
