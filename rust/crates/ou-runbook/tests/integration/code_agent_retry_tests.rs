//! A model call that fails, and what the code agent does about it, against Node's
//! (`packages/Runner/Tests/CodeAgents/InHouseCodeAgentCompletionRetry.test.ts`,
//! `InHouseCodeAgentContextWindow.test.ts`, `InHouseCodeAgentLongTask.test.ts`).
//!
//! - A server out of reach, or a provider down or overloaded, is waited out (a minute, then
//!   five), the run kept alive meanwhile, and the same call made again - never a tool run twice.
//! - A refusal no repeat gets past fails the task at once, in the server's words.
//! - A conversation too long for the model's window, or for the server to take in one request,
//!   is cut to half and asked again at once, and the smaller size kept.
//!
//! The real agent in a real workspace, with a scripted model and the waits recorded, not made:
//! no test waits a minute.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_runbook::code_agent_context::measure_context_chars;
use ou_runbook::code_fix_log::CodeFixTaskLog;
use ou_runbook::{
    CodeAgentError, CodeAgentServer, CodeFixTaskContext, CodeFixTaskType, InHouseCodeAgent,
    LlmCallOptions, LlmCompletionResponse, LlmMessage, LlmToolCall, LlmToolDefinition,
    ModelCallFailure, OpenPullRequestRequest, RunnerSandboxConfig, RunnerSandboxDriver,
    SecretRedactor, WorkingCopy,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::time::Instant;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the model answers one call with.
#[derive(Debug, Clone)]
enum Answer {
    Reply(LlmCompletionResponse),
    Fail(ModelCallFailure),
}

/// One call as the model saw it.
#[derive(Debug, Clone)]
struct Sent {
    /// The conversation as JSON, as it was sent.
    json: String,
    messages: Vec<LlmMessage>,
    with_tools: bool,
    options: LlmCallOptions,
}

type Respond = Box<dyn Fn(usize, &[LlmMessage], bool) -> Answer + Send + Sync>;

/// A OneUptime whose model answers as `respond` says, recording every call and every time it
/// is told the run is still working.
struct Server {
    respond: Respond,
    sent: Mutex<Vec<Sent>>,
    kept_alive: Mutex<Vec<String>>,
    kept_alive_at: Mutex<Vec<Instant>>,
    /// Whether it never answers that the run is still working.
    leaves_unanswered: AtomicBool,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Server")
    }
}

impl Server {
    fn driven(
        respond: impl Fn(usize, &[LlmMessage], bool) -> Answer + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            respond: Box::new(respond),
            sent: Mutex::new(Vec::new()),
            kept_alive: Mutex::new(Vec::new()),
            kept_alive_at: Mutex::new(Vec::new()),
            leaves_unanswered: AtomicBool::new(false),
        })
    }

    /// The model's answers, in order; the last one again once they run out.
    fn scripted(answers: impl IntoIterator<Item = Answer>) -> Arc<Self> {
        let answers: Mutex<VecDeque<Answer>> = Mutex::new(answers.into_iter().collect());
        Self::driven(move |_, _, _| {
            let mut answers = answers.lock();
            if answers.len() > 1 {
                answers.pop_front()
            } else {
                answers.front().cloned()
            }
            .unwrap_or_else(|| done("Done."))
        })
    }

    fn calls(&self) -> usize {
        self.sent.lock().len()
    }

    fn sent(&self, index: usize) -> Sent {
        self.sent.lock()[index].clone()
    }
}

#[async_trait]
impl CodeAgentServer for Server {
    async fn llm_completion(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        self.llm_completion_within(task_id, messages, tools, LlmCallOptions::default())
            .await
    }

    async fn llm_completion_within(
        &self,
        _task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
        options: LlmCallOptions,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        let index = {
            let mut sent = self.sent.lock();
            sent.push(Sent {
                json: serde_json::to_string(messages).unwrap_or_default(),
                messages: messages.to_vec(),
                with_tools: !tools.is_empty(),
                options,
            });
            sent.len() - 1
        };
        match (self.respond)(index, messages, !tools.is_empty()) {
            Answer::Reply(reply) => Ok(reply),
            Answer::Fail(failure) => Err(CodeAgentError::ModelCall(failure)),
        }
    }

    async fn keep_run_alive(&self, task_id: &str) {
        self.kept_alive.lock().push(task_id.to_string());
        self.kept_alive_at.lock().push(Instant::now());
        if self.leaves_unanswered.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    }

    async fn open_pull_request(
        &self,
        _req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        Ok("https://git.example/pr/1".to_string())
    }
}

fn done(content: &str) -> Answer {
    Answer::Reply(LlmCompletionResponse {
        content: content.to_string(),
        tool_calls: Vec::new(),
        limits: None,
        context_window_tokens: None,
    })
}

fn call(name: &str, arguments: Value, id: &str) -> LlmToolCall {
    LlmToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments,
    }
}

fn calling(calls: Vec<LlmToolCall>) -> Answer {
    Answer::Reply(LlmCompletionResponse {
        content: String::new(),
        tool_calls: calls,
        limits: None,
        context_window_tokens: None,
    })
}

fn unreachable() -> Answer {
    Answer::Fail(ModelCallFailure {
        message: "The OneUptime server could not be reached for the model call: connect ECONNREFUSED 127.0.0.1:443".to_string(),
        status: None,
        failure_kind: None,
        timed_out: false,
    })
}

fn refused(status: u16, failure_kind: Option<&str>, message: &str) -> Answer {
    Answer::Fail(ModelCallFailure {
        message: message.to_string(),
        status: Some(status),
        failure_kind: failure_kind.map(ToOwned::to_owned),
        timed_out: false,
    })
}

fn context() -> CodeFixTaskContext {
    CodeFixTaskContext {
        task_id: "task-1".to_string(),
        task_type: CodeFixTaskType::FixException,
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

/// The agent, with every wait before a call is made again recorded instead of made.
fn agent(server: Arc<Server>) -> (InHouseCodeAgent, Arc<Mutex<Vec<Duration>>>) {
    let waits = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&waits);
    let agent = InHouseCodeAgent::new(
        server,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
    .with_retry_pause(move |wait| {
        recorded.lock().push(wait);
        async {}
    });
    (agent, waits)
}

/// The agent's log lines, as its task's page would show them.
fn logged(agent: InHouseCodeAgent) -> (InHouseCodeAgent, impl FnOnce() -> Vec<String>) {
    let (log, mut lines) =
        CodeFixTaskLog::to_channel("Fix Exception", Arc::new(SecretRedactor::new()));
    let read = move || {
        let mut read = Vec::new();
        while let Ok(line) = lines.try_recv() {
            if let Some(line) = line.line() {
                read.push(line.message.clone());
            }
        }
        read
    };
    (agent.with_task_log(log), read)
}

fn workspace(files: &[(&str, String)]) -> Result<TempDir, Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("README.md"), "# app\n")?;
    for (name, content) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
    }
    Ok(dir)
}

/// A source file whose whole read is about `lines` times 95 characters.
fn big_source(lines: usize) -> String {
    (0..lines)
        .map(|index| {
            format!(
                "export const value{index}: string = \"{}\";\n",
                "v".repeat(70)
            )
        })
        .collect()
}

async fn run(
    agent: &InHouseCodeAgent,
    workspace: &TempDir,
) -> Result<ou_runbook::CodeAgentRunOutcome, CodeAgentError> {
    let copy = WorkingCopy::open(workspace.path()).await?;
    agent.run(&context(), &copy, "oneuptime/fix", false).await
}

#[tokio::test]
async fn a_server_out_of_reach_is_waited_out_the_run_kept_alive_and_the_same_call_made_again(
) -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([
        calling(vec![call(
            "read_file",
            json!({ "path": "README.md" }),
            "c1",
        )]),
        unreachable(),
        done("Read the README."),
    ]);
    let (agent, waits) = agent(server.clone());

    let outcome = run(&agent, &workspace).await?;

    assert_eq!(outcome.summary, "Read the README.");
    assert_eq!(server.calls(), 3);
    // The repeat is the very call that failed: the same conversation.
    assert_eq!(server.sent(2).json, server.sent(1).json);
    // A minute, give or take a fifth.
    let waits = waits.lock().clone();
    assert_eq!(waits.len(), 1);
    assert!((48..=72).contains(&waits[0].as_secs()), "{waits:?}");
    // The run was kept alive while it waited.
    assert_eq!(*server.kept_alive.lock(), vec!["task-1".to_string()]);
    Ok(())
}

#[tokio::test]
async fn a_tool_is_never_run_twice_only_the_model_call_is_made_again() -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([
        calling(vec![call(
            "run_command",
            json!({ "command": "echo ran >> counter.txt" }),
            "c1",
        )]),
        unreachable(),
        unreachable(),
        done("Done."),
    ]);
    let (agent, waits) = agent(server.clone());

    let outcome = run(&agent, &workspace).await?;

    assert_eq!(outcome.summary, "Done.");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("counter.txt"))?,
        "ran\n"
    );
    assert_eq!(waits.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_provider_unavailable_is_waited_out_three_times_in_all_then_fails_in_the_servers_words(
) -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([refused(
        503,
        Some("ProviderUnavailable"),
        "The AI provider is overloaded. Try again later.",
    )]);
    let (agent, waits) = agent(server.clone());

    let failed = run(&agent, &workspace).await;

    assert_eq!(
        failed.err().map(|error| error.to_string()),
        Some("The AI provider is overloaded. Try again later.".to_string())
    );
    assert_eq!(server.calls(), 3);
    // A minute, then five.
    let waits = waits.lock().clone();
    assert_eq!(waits.len(), 2);
    assert!(waits[1] >= Duration::from_secs(240), "{waits:?}");
    Ok(())
}

#[tokio::test]
async fn each_wait_is_in_the_runs_log() -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([unreachable(), done("Done.")]);
    let (agent, _waits) = agent(server);
    let (agent, read) = logged(agent);

    run(&agent, &workspace).await?;

    let lines = read();
    assert!(
        lines.iter().any(|line| line.contains(
            "The model call failed (The OneUptime server could not be reached for the model call: connect ECONNREFUSED 127.0.0.1:443). Trying again in "
        ) && line.ends_with(" seconds (attempt 2 of 3).")),
        "{lines:#?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_fails_the_task_at_once_in_the_servers_words() -> TestResult {
    let workspace = workspace(&[])?;
    // Words that tell nothing, and a 400: a refusal.
    let server = Server::scripted([refused(
        400,
        Some("Other"),
        "This run is no longer running.",
    )]);
    let (agent, waits) = agent(server.clone());

    let failed = run(&agent, &workspace).await;

    assert_eq!(
        failed.err().map(|error| error.to_string()),
        Some("This run is no longer running.".to_string())
    );
    assert_eq!(server.calls(), 1);
    assert!(waits.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_limit_the_project_set_fails_the_task_at_once() -> TestResult {
    let workspace = workspace(&[])?;
    // A 429, but the server's words are a limit no wait gets past.
    let server = Server::scripted([refused(
        429,
        Some("LimitReached"),
        "This project has reached its daily AI token limit.",
    )]);
    let (agent, waits) = agent(server.clone());

    assert!(run(&agent, &workspace).await.is_err());
    assert_eq!(server.calls(), 1);
    assert!(waits.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_conversation_too_long_for_the_window_is_cut_to_half_and_asked_again_at_once(
) -> TestResult {
    let workspace = workspace(&[("src/big.ts", big_source(600))])?;
    let server = Server::scripted([
        calling(vec![call(
            "read_file",
            json!({ "path": "src/big.ts" }),
            "c1",
        )]),
        refused(
            400,
            Some("ContextWindow"),
            "prompt is too long: 213000 tokens > 200000 maximum",
        ),
        done("Read it."),
    ]);
    let (agent, waits) = agent(server.clone());
    let (agent, read) = logged(agent);

    let outcome = run(&agent, &workspace).await?;

    assert_eq!(outcome.summary, "Read it.");
    assert_eq!(server.calls(), 3);
    assert!(waits.lock().is_empty());
    // The repeat carried less of the conversation, and every call its answer.
    let (refused_call, repeat) = (server.sent(1), server.sent(2));
    assert!(
        repeat.json.len() < refused_call.json.len() / 2,
        "{} then {}",
        refused_call.json.len(),
        repeat.json.len()
    );
    let answers = repeat
        .messages
        .iter()
        .filter(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some("c1"))
        .count();
    assert_eq!(answers, 1);
    assert!(read().iter().any(|line| line.ends_with(
        "The model said the conversation was too long for its context window; trying again with less of it."
    )));
    Ok(())
}

#[tokio::test]
async fn a_conversation_too_long_fails_in_the_servers_words_once_nothing_more_can_be_cut(
) -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([refused(
        400,
        Some("ContextWindow"),
        "This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.",
    )]);
    let (agent, waits) = agent(server.clone());

    let failed = run(&agent, &workspace).await;

    assert!(failed.err().is_some_and(|error| error
        .to_string()
        .contains("maximum context length is 8192 tokens")));
    assert!(waits.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_conversation_larger_than_the_server_takes_is_cut_to_half_and_sent_again_at_once(
) -> TestResult {
    let workspace = workspace(&[("src/big.ts", big_source(600))])?;
    // A proxy's page: no words the agent knows, only the status.
    let server = Server::scripted([
        calling(vec![call(
            "read_file",
            json!({ "path": "src/big.ts" }),
            "c1",
        )]),
        refused(413, None, "LLM completion request failed (HTTP 413)"),
        done("Read it."),
    ]);
    let (agent, waits) = agent(server.clone());
    let (agent, read) = logged(agent);

    let outcome = run(&agent, &workspace).await?;

    assert_eq!(outcome.summary, "Read it.");
    assert_eq!(server.calls(), 3);
    assert!(waits.lock().is_empty());
    assert!(server.sent(2).json.len() < server.sent(1).json.len() / 2);
    assert!(read().iter().any(|line| line.ends_with(
        "The conversation was larger than the OneUptime server takes in one request; trying again with less of it."
    )));
    Ok(())
}

#[tokio::test]
async fn a_conversation_larger_than_the_server_takes_fails_once_nothing_more_can_be_cut(
) -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([refused(
        413,
        None,
        "LLM completion request failed (HTTP 413)",
    )]);
    let (first, waits) = agent(server.clone());

    let failed = run(&first, &workspace).await;

    assert_eq!(
        failed.err().map(|error| error.to_string()),
        Some("LLM completion request failed (HTTP 413)".to_string())
    );
    assert_eq!(server.calls(), 1);
    assert!(waits.lock().is_empty());
    // Any other refusal of the request is still a refusal.
    let server = Server::scripted([refused(
        400,
        None,
        "LLM completion request failed (HTTP 400)",
    )]);
    let (agent, waits) = agent(server.clone());
    assert!(run(&agent, &workspace).await.is_err());
    assert_eq!(server.calls(), 1);
    assert!(waits.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn every_model_call_says_how_long_it_may_take() -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([done("Done.")]);
    let (agent, _waits) = agent(server.clone());

    run(&agent, &workspace).await?;

    let options = server.sent(0).options;
    // Until the run's last call would be late, never less than two minutes.
    assert!(options
        .timeout
        .is_some_and(|timeout| timeout >= Duration::from_secs(120)));
    assert_eq!(options.max_tokens, None);
    Ok(())
}

#[tokio::test]
async fn the_last_call_a_limit_asks_for_is_made_again_too() -> TestResult {
    let workspace = workspace(&[])?;
    // The first answer says the run's time is up: the next call is its last, without tools.
    let server = Server::scripted([
        Answer::Reply(LlmCompletionResponse {
            content: String::new(),
            tool_calls: vec![call("read_file", json!({ "path": "README.md" }), "c1")],
            limits: Some(json!({ "timeLeftMs": 0, "timeLimitInMinutes": 30 })),
            context_window_tokens: None,
        }),
        unreachable(),
        done("Here is what I found."),
    ]);
    let (agent, waits) = agent(server.clone());

    let outcome = run(&agent, &workspace).await?;

    assert!(
        outcome.summary.starts_with("Here is what I found."),
        "{}",
        outcome.summary
    );
    assert_eq!(server.calls(), 3);
    assert!(!server.sent(1).with_tools && !server.sent(2).with_tools);
    assert_eq!(waits.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_command_that_runs_long_keeps_the_run_alive() -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([
        calling(vec![call(
            "run_command",
            json!({ "command": "sleep 1" }),
            "c1",
        )]),
        done("Done."),
    ]);
    let (agent, _waits) = agent(server.clone());
    let agent = agent.with_keep_alive_interval(Duration::from_millis(200));

    run(&agent, &workspace).await?;

    assert!(
        !server.kept_alive.lock().is_empty(),
        "the run was never kept alive while its command ran"
    );
    Ok(())
}

/// A command is not held up by a server that takes its time to answer that the run still works.
#[tokio::test]
async fn a_command_goes_on_while_the_server_answers_that_the_run_still_works() -> TestResult {
    let workspace = workspace(&[])?;
    let server = Server::scripted([
        calling(vec![call(
            "run_command",
            json!({ "command": "sleep 1; echo built" }),
            "c1",
        )]),
        done("Done."),
    ]);
    server.leaves_unanswered.store(true, Ordering::Relaxed);
    let (agent, _waits) = agent(server.clone());
    let agent = agent.with_keep_alive_interval(Duration::from_millis(100));

    let run = run(&agent, &workspace);
    let outcome = tokio::time::timeout(Duration::from_secs(60), run).await??;

    assert_eq!(outcome.summary, "Done.");
    assert_eq!(server.kept_alive.lock().len(), 1);
    // The model is told what the command wrote meanwhile.
    let messages = server.sent(1).messages;
    let is_told =
        |message: &LlmMessage| message.role == "tool" && message.content.contains("built");
    assert!(messages.iter().any(is_told), "{messages:?}");
    Ok(())
}

#[tokio::test]
async fn a_build_that_is_silent_for_a_quarter_of_an_hour_keeps_the_run_alive() -> TestResult {
    let workspace = workspace(&[])?;
    let copy = WorkingCopy::open(workspace.path()).await?;
    let server = Server::scripted([refused(400, Some("ProviderRejected"), "No repair today.")]);
    let (agent, _waits) = agent(server.clone());
    let ctx = CodeFixTaskContext {
        build_command: Some("sleep 3600".to_string()),
        ..context()
    };
    // From here on the clock jumps to the next thing that is waited for.
    tokio::time::pause();
    let begun = Instant::now();

    let verified = agent.verify_with_repairs(&ctx, &copy, "Fix it").await;

    // The build ran for as long as it may.
    let output = verified.output_tail.unwrap_or_default();
    assert!(
        output.contains(
            "(The build command was killed after exceeding the 900s verification timeout.)"
        ),
        "{output}"
    );
    // The killed command takes a moment of its own to end, in which the clock goes on jumping.
    let after: Vec<u64> = server
        .kept_alive_at
        .lock()
        .iter()
        .map(|at| at.duration_since(begun).as_secs() / 60)
        .take_while(|minutes| *minutes < 15)
        .collect();
    assert_eq!(after, [2, 4, 6, 8, 10, 12, 14]);
    assert!(server.kept_alive.lock().iter().all(|id| id == "task-1"));
    Ok(())
}

/// The model's call that reads `path`, numbered by its round.
fn read(path: &str, round: usize, call_index: usize) -> LlmToolCall {
    call(
        "read_file",
        json!({ "path": path }),
        &format!("r{round}-{call_index}"),
    )
}

#[tokio::test]
async fn a_window_the_server_got_wrong_is_met_by_halving_and_the_smaller_size_is_kept() -> TestResult
{
    // The server says a million tokens; the model holds 60,000 characters.
    const HOLDS: usize = 60_000;
    let files: Vec<(String, String)> = (1..=8)
        .map(|index| (format!("src/part{index}.ts"), big_source(200)))
        .collect();
    let named: Vec<(&str, String)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.clone()))
        .collect();
    let workspace = workspace(&named)?;
    // The parts the model has asked to read: one a call it is served, eight in all.
    let asked = Mutex::new(0usize);
    let server = Server::driven(move |index, messages, with_tools| {
        if measure_context_chars(messages) > HOLDS {
            return refused(
                400,
                Some("ContextWindow"),
                "prompt is too long for this model's context window",
            );
        }
        let mut asked = asked.lock();
        let answer = if with_tools && *asked < 8 {
            *asked += 1;
            vec![read(&format!("src/part{}.ts", *asked), *asked, index)]
        } else {
            Vec::new()
        };
        Answer::Reply(LlmCompletionResponse {
            content: if answer.is_empty() {
                "Read every part.".to_string()
            } else {
                String::new()
            },
            tool_calls: answer,
            limits: None,
            context_window_tokens: Some(1_000_000),
        })
    });
    let (agent, waits) = agent(server.clone());

    let outcome = run(&agent, &workspace).await?;

    assert_eq!(outcome.summary, "Read every part.");
    assert!(waits.lock().is_empty());
    let sent = server.sent.lock().clone();
    let refusals: Vec<bool> = sent
        .iter()
        .map(|call| measure_context_chars(&call.messages) > HOLDS)
        .collect();
    let first_refusal = refusals.iter().position(|refused| *refused);
    let served_after = first_refusal.and_then(|first| {
        refusals
            .iter()
            .enumerate()
            .position(|(index, refused)| index > first && !refused)
    });
    // Refused only while it learned the window - a few halvings in a row - and never again
    // after, though every answer still says a million.
    let (Some(first_refusal), Some(served_after)) = (first_refusal, served_after) else {
        return Err(format!("never refused, or never served after: {refusals:?}").into());
    };
    assert!(served_after - first_refusal <= 4, "{refusals:?}");
    assert!(
        refusals[served_after..].iter().all(|refused| !refused),
        "{refusals:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_model_that_keeps_repeating_itself_is_stopped_however_often_its_conversation_is_cut(
) -> TestResult {
    // Five files of about 24,000 characters each, read every round, and the same five answers:
    // the conversation passes its size every other round and is cut. Cutting it is no reason to
    // forget what the model still has in front of it: the repeats are still a circle.
    let files: Vec<(String, String)> = (1..=5)
        .map(|index| (format!("src/large{index}.ts"), big_source(250)))
        .collect();
    let named: Vec<(&str, String)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.clone()))
        .collect();
    let workspace = workspace(&named)?;
    let server = Server::driven(|index, _messages, with_tools| {
        // Past twenty calls the run was never stopped: it answers so.
        let calls: Vec<LlmToolCall> = if with_tools && index < 20 {
            (1..=5)
                .map(|file| read(&format!("src/large{file}.ts"), index, file))
                .collect()
        } else {
            Vec::new()
        };
        Answer::Reply(LlmCompletionResponse {
            content: match (calls.is_empty(), with_tools) {
                (false, _) => String::new(),
                (true, true) => "Never stopped.".to_string(),
                (true, false) => "Stopped going in circles.".to_string(),
            },
            tool_calls: calls,
            limits: None,
            context_window_tokens: None,
        })
    });
    let (agent, _waits) = agent(server.clone());
    let (agent, read_log) = logged(agent);

    let outcome = run(&agent, &workspace).await?;

    let sent = server.sent.lock().clone();
    // One round that showed something, five that showed nothing new, the answer.
    assert_eq!(
        sent.iter().map(|call| call.with_tools).collect::<Vec<_>>(),
        [true, true, true, true, true, true, false]
    );
    assert!(
        outcome.summary.starts_with("Stopped going in circles."),
        "{}",
        outcome.summary
    );
    assert!(outcome.stopped_by_loop_detector);
    // Told to change course after three rounds that showed nothing new.
    let nudged: Vec<bool> = sent
        .iter()
        .map(|call| {
            call.messages.iter().any(|m| {
                m.role == "user"
                    && m.content
                        .contains("returned only results you had already seen")
            })
        })
        .collect();
    assert_eq!(nudged, [false, false, false, false, true, true, true]);
    // Cut before calls - each call inside the size, every call answered.
    assert!(read_log()
        .iter()
        .any(|line| line.contains("Kept the conversation inside the model's context window")));
    for call in &sent {
        assert!(measure_context_chars(&call.messages) <= 300_000);
        let mut open: Vec<String> = Vec::new();
        for message in &call.messages {
            if message.role == "assistant" {
                assert!(open.is_empty());
                open = message.tool_calls.iter().map(|c| c.id.clone()).collect();
            } else if message.role == "tool" {
                let id = message.tool_call_id.clone().unwrap_or_default();
                assert!(open.contains(&id), "a result for no call: {id}");
                open.retain(|open| *open != id);
            }
        }
    }
    Ok(())
}
