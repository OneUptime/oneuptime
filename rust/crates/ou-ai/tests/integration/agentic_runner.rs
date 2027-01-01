//! AgenticStepRunner's paths, as Node's AgenticStepRunner.run takes them
//! (packages/Common/Server/Utils/AI/AgenticStepRunner.ts): the single call of
//! a step without tools, the bounded tool loop and its wrap-up turn, answers
//! continued past the output length limit, cancellation, tool dispatch and
//! refusals in Node's words, redaction, and the structured-output repair loop.

use async_trait::async_trait;
use ou_ai::tool_frame::frame;
use ou_ai::*;
use ou_runtime::app_metrics::automation::{AI_TOOL_CALL_COUNT, AI_TOOL_CALL_DURATION};
use ou_runtime::testing::OtherWork;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A model that gives the scripted replies in order, and records what it
/// was asked.
#[derive(Debug, Default)]
struct Script {
    replies: Mutex<VecDeque<Result<LLMCompletionResponse, LlmError>>>,
    asked: Mutex<Vec<LLMCompletionRequest>>,
}

#[async_trait]
impl LlmCompletionBackend for Script {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.asked.lock().push(request.clone());
        self.replies
            .lock()
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::Transport("script ran out".to_string())))
    }
}

fn answer(content: &str) -> Result<LLMCompletionResponse, LlmError> {
    stopped_at(content, StopReason::Stop)
}

fn stopped_at(content: &str, stop: StopReason) -> Result<LLMCompletionResponse, LlmError> {
    Ok(LLMCompletionResponse {
        content: content.to_string(),
        tool_calls: None,
        stop_reason: Some(stop),
        usage: Some(LLMUsage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        }),
        model_name: None,
        reasoning: None,
    })
}

fn calling(
    name: &str,
    arguments: Value,
    parse_error: Option<&str>,
) -> Result<LLMCompletionResponse, LlmError> {
    calling_all(&[(name, arguments, parse_error)])
}

fn calling_all(calls: &[(&str, Value, Option<&str>)]) -> Result<LLMCompletionResponse, LlmError> {
    Ok(LLMCompletionResponse {
        content: String::new(),
        tool_calls: Some(
            calls
                .iter()
                .enumerate()
                .map(|(index, (name, arguments, parse_error))| LLMToolCall {
                    id: format!("call-{}", index + 1),
                    name: name.to_string(),
                    arguments: match arguments {
                        Value::Object(map) => map.clone(),
                        _ => Map::new(),
                    },
                    arguments_parse_error: parse_error.map(ToString::to_string),
                })
                .collect(),
        ),
        stop_reason: Some(StopReason::ToolUse),
        usage: None,
        model_name: None,
        reasoning: None,
    })
}

fn provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

fn step() -> AgenticStepRunRequest {
    AgenticStepRunRequest::new(
        "p1",
        "Workflow AI",
        vec![LLMMessage::user("Summarise.")],
        provider(),
    )
}

fn runner(
    replies: Vec<Result<LLMCompletionResponse, LlmError>>,
) -> (AgenticStepRunner, Arc<Script>) {
    let script = Arc::new(Script {
        replies: Mutex::new(replies.into()),
        asked: Mutex::new(Vec::new()),
    });
    let runner = AgenticStepRunner::new(
        Arc::clone(&script) as Arc<dyn LlmCompletionBackend>,
        Arc::new(InMemoryObservabilityExecutor::with_defaults()),
    );
    (runner, script)
}

fn with_usage(
    reply: Result<LLMCompletionResponse, LlmError>,
    total_tokens: u64,
) -> Result<LLMCompletionResponse, LlmError> {
    reply.map(|response| LLMCompletionResponse {
        usage: Some(LLMUsage {
            prompt_tokens: total_tokens,
            completion_tokens: 0,
            total_tokens,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        }),
        ..response
    })
}

fn toolbox_step() -> AgenticStepRunRequest {
    AgenticStepRunRequest {
        enable_observability_toolbox: true,
        allowed_toolbox_tool_names: Some(vec!["search_logs".to_string()]),
        ..step()
    }
}

/// Cancelled once it has been asked `after` times; failing when `fails`.
#[derive(Debug)]
struct CancelAfter {
    after: Mutex<u32>,
    fails: bool,
}

#[async_trait]
impl CancellationProbe for CancelAfter {
    async fn is_cancelled(&self) -> Result<bool, String> {
        if self.fails {
            return Err("the store is down".to_string());
        }
        let mut after = self.after.lock();
        if *after == 0 {
            return Ok(true);
        }
        *after -= 1;
        Ok(false)
    }
}

fn cancel_after(after: u32) -> Option<Arc<dyn CancellationProbe>> {
    Some(Arc::new(CancelAfter {
        after: Mutex::new(after),
        fails: false,
    }))
}

/// A model that takes 400 ms to give the script's reply.
#[derive(Debug)]
struct Slow(Arc<Script>);

#[async_trait]
impl LlmCompletionBackend for Slow {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        self.0.complete(request).await
    }
}

/// External tools that answer, throw, fail or are cancelled by their name.
#[derive(Debug)]
struct Externals;

#[async_trait]
impl ExternalMcpToolExecutor for Externals {
    async fn execute_external_tool(
        &self,
        tool: &ExternalReadOnlyMcpTool,
        _arguments: &Map<String, Value>,
        _run_deadline_at_ms: i64,
    ) -> Result<ToolExecutionOutcome, ToolCallInterruption> {
        let outcome = |success, text: &str, error_message: Option<&str>| ToolExecutionOutcome {
            success,
            text: text.to_string(),
            row_count: Some(2),
            error_message: error_message.map(ToString::to_string),
            details: None,
        };
        match tool.definition.name.as_str() {
            "ext_throws" => Err(ToolCallInterruption::Failed(
                "refused with password=hunter22".to_string(),
            )),
            "ext_cancelled" => Err(ToolCallInterruption::Cancelled),
            "ext_fails" => Ok(outcome(false, "denied: password=hunter22", None)),
            "ext_fails_saying" => Ok(outcome(false, "denied", Some("bad token=abcd1234efgh"))),
            "ext_fails_blank" => Ok(outcome(false, "denied: password=hunter22", Some(""))),
            _ => Ok(outcome(true, "ext ok password=hunter22", None)),
        }
    }
}

/// A toolbox whose tools throw.
#[derive(Debug)]
struct Throwing;

#[async_trait]
impl ObservabilityToolExecutor for Throwing {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        _tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        Err("connection refused, password=hunter22".to_string())
    }
}

fn extra(name: &str, is_read_only: bool) -> ExternalReadOnlyMcpTool {
    ExternalReadOnlyMcpTool {
        definition: LLMToolDefinition {
            name: name.to_string(),
            description: format!("{name} tool"),
            input_schema: json!({"type": "object"}),
        },
        is_read_only,
        server_label: "ext".to_string(),
    }
}

fn last_message(request: &LLMCompletionRequest) -> String {
    request
        .messages
        .last()
        .map(|message| message.content.clone())
        .unwrap_or_default()
}

fn credentials_redacted(text: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(
        text,
        RedactionOptions {
            keep_security_observables: true,
        },
    )
    .text
}

#[tokio::test]
async fn a_step_without_tools_makes_one_call_and_redacts_its_answer() -> TestResult {
    let said = "Restarted it; password=hunter22 came from 8.8.8.8.";
    let (run, script) = runner(vec![answer(said)]);
    let mut request = step();
    request.request_timeout_in_ms = Some(5_000);
    request.request_retries = Some(1);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.content, credentials_redacted(said));
    assert!(result.content.contains("8.8.8.8") && !result.content.contains("hunter22"));
    assert_eq!(result.redaction_count, 1);
    assert_eq!((result.llm_call_count, result.total_tokens), (1, 15));
    let asked = script.asked.lock().clone();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].tools.is_none());
    assert_eq!(asked[0].request_timeout_in_ms, Some(5_000));
    assert_eq!(asked[0].request_retries, Some(1));

    // Kept as said when asked to; a timeout held within the step's own time limit.
    let (run, script) = runner(vec![answer(said)]);
    request.redact_output_secrets = false;
    request.request_timeout_in_ms = None;
    request.max_wall_clock_ms = Some(60_000);
    let result = run.run(&request).await?;
    assert_eq!((result.content.as_str(), result.redaction_count), (said, 0));
    let timeout = script.asked.lock()[0].request_timeout_in_ms.unwrap_or(0);
    assert!((58_000..=60_000).contains(&timeout), "{timeout}");

    // A deadline already passed sends no timeout at all.
    let (run, script) = runner(vec![answer("")]);
    request.deadline_at_ms = Some(0);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(script.asked.lock()[0].request_timeout_in_ms, None);

    // A model call that fails is the step's error.
    let (run, _) = runner(vec![Err(LlmError::Transport("down".to_string()))]);
    assert!(run.run(&step()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_cancelled_step_stops_where_node_checks() -> TestResult {
    // Before the single call, in the words asked for or Node's own.
    let (run, script) = runner(vec![answer("never")]);
    let mut request = step();
    request.is_cancelled = cancel_after(0);
    let result = run.run(&request).await?;
    assert!(result.cancelled && !result.success);
    assert_eq!(
        result.error_message.as_deref(),
        Some("Execution was cancelled.")
    );
    assert!(script.asked.lock().is_empty());
    request.cancelled_message = Some("The runbook was stopped.".to_string());
    let result = run.run(&request).await?;
    assert_eq!(
        result.error_message.as_deref(),
        Some("The runbook was stopped.")
    );
    request.cancelled_message = Some(String::new());
    let result = run.run(&request).await?;
    assert_eq!(
        result.error_message.as_deref(),
        Some("Execution was cancelled.")
    );

    // A probe that fails is no cancellation.
    let (run, _) = runner(vec![answer("done")]);
    request.is_cancelled = Some(Arc::new(CancelAfter {
        after: Mutex::new(0),
        fails: true,
    }));
    assert!(run.run(&request).await?.success);

    // At the top of the loop, before a tool call, and before a repair.
    let search = || calling("search_logs", json!({"q": "x"}), None);
    for (after, calls) in [(0, 0), (1, 1)] {
        let (run, script) = runner(vec![search(), answer("done")]);
        let mut request = toolbox_step();
        request.is_cancelled = cancel_after(after);
        let result = run.run(&request).await?;
        assert!(result.cancelled, "{after}");
        assert_eq!(script.asked.lock().len(), calls);
        assert_eq!(
            (result.llm_call_count, result.tool_call_count),
            (calls as u64, 0)
        );
    }
    let (run, script) = runner(vec![answer("not json")]);
    let mut request = step();
    request.output_schema = Some(json!({"type": "object"}));
    request.is_cancelled = cancel_after(1);
    let result = run.run(&request).await?;
    assert!(result.cancelled);
    assert_eq!(script.asked.lock().len(), 1);

    // An external tool cancelled while it ran.
    let (run, _) = runner(vec![calling("ext_cancelled", json!({}), None)]);
    let run = run.with_external_mcp(Arc::new(Externals));
    let mut request = step();
    request.extra_tools = vec![extra("ext_cancelled", true)];
    let result = run.run(&request).await?;
    assert!(result.cancelled);
    assert_eq!(result.tool_call_count, 1);
    Ok(())
}

#[tokio::test]
async fn a_step_near_a_limit_is_told_to_wrap_up_in_node_words() -> TestResult {
    let search = || calling("search_logs", json!({"q": "x"}), None);

    // The last model call it may make: no tools, and told so.
    let (run, script) = runner(vec![search(), answer("found it")]);
    let mut request = toolbox_step();
    request.max_steps = Some(2);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.content, "found it");
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCalls));
    let limits = AIAgentRunLimits {
        max_llm_calls: Some(2),
        ..AIAgentRunLimits::default()
    };
    assert_eq!(
        result.stop_note.as_deref(),
        Some(limits.stop_note(AIRunStopReason::ModelCalls, None).as_str())
    );
    assert_eq!(
        result.stop_note_text,
        Some(limits.stop_note_text(AIRunStopReason::ModelCalls))
    );
    {
        let asked = script.asked.lock();
        assert!(asked[0].tools.is_some() && asked[1].tools.is_none());
        assert_eq!(
            last_message(&asked[1]),
            limits.wrap_up_instruction(AIRunStopReason::ModelCalls)
        );
    }

    // A step of one call answers in it, told of no limit.
    let (run, script) = runner(vec![answer("at once")]);
    request.max_steps = Some(1);
    let result = run.run(&request).await?;
    assert_eq!(
        (result.content.as_str(), result.stop_reason),
        ("at once", None)
    );
    assert_eq!(last_message(&script.asked.lock()[0]), "Summarise.");
    assert!(script.asked.lock()[0].tools.is_none());

    // The project allows a run one call: its answer says so.
    let (run, script) = runner(vec![answer("in one call")]);
    let mut request = toolbox_step();
    let one_call = AIAgentRunLimits {
        max_llm_calls: Some(1),
        ..AIAgentRunLimits::default()
    };
    request.run_limits = Some(one_call.clone());
    let result = run.run(&request).await?;
    assert_eq!(result.content, "in one call");
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCalls));
    assert_eq!(
        result.stop_note_text,
        Some(one_call.stop_note_text(AIRunStopReason::ModelCalls))
    );
    assert!(script.asked.lock()[0].tools.is_none());

    // The project's own token limit, one call away: its note links its setting.
    let (run, script) = runner(vec![with_usage(search(), 15), answer("tokens")]);
    let mut request = toolbox_step();
    request.run_limits = Some(AIAgentRunLimits {
        max_tokens: Some(20),
        ..AIAgentRunLimits::default()
    });
    request.limits_settings_url = Some("https://oneuptime.example/limits".to_string());
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Tokens));
    assert!(result
        .stop_note
        .as_deref()
        .is_some_and(|note| note.ends_with("(https://oneuptime.example/limits)._")));
    assert_eq!(script.asked.lock().len(), 2);

    // Reached: no call may answer, and an empty answer is the stop.
    let (run, script) = runner(vec![with_usage(search(), 25), answer("never")]);
    request.limits_settings_url = None;
    let result = run.run(&request).await?;
    assert!(!result.success);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Tokens));
    assert_eq!(result.error_message, result.stop_note_text);
    assert_eq!(script.asked.lock().len(), 1);

    // Tool calls past the cap are skipped in Node's words, then the run wraps up.
    let two = || {
        calling_all(&[
            ("search_logs", json!({"q": "a"}), None),
            ("search_logs", json!({"q": "b"}), None),
        ])
    };
    let (run, script) = runner(vec![two(), answer("enough")]);
    let mut request = toolbox_step();
    request.max_tool_calls = Some(1);
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ToolCalls));
    assert_eq!(result.tool_call_count, 1);
    let limits = AIAgentRunLimits {
        max_tool_calls: Some(1),
        ..AIAgentRunLimits::default()
    };
    {
        let asked = script.asked.lock();
        let skipped = asked[1]
            .messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("call-2"))
            .map(|message| message.content.clone());
        assert_eq!(
            skipped,
            Some(limits.skipped_tool_call_text(AIRunStopReason::ToolCalls))
        );
        assert_eq!(
            last_message(&asked[1]),
            limits.wrap_up_instruction(AIRunStopReason::ToolCalls)
        );
    }

    // Out of time before it began: no call, and the stop is the answer.
    let (run, script) = runner(vec![answer("never")]);
    let mut request = toolbox_step();
    request.deadline_at_ms = Some(chrono::Utc::now().timestamp_millis() + 500);
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    assert!(!result.success && script.asked.lock().is_empty());
    assert_eq!(
        result.error_message.as_deref(),
        Some(
            "This run stopped at the default time limit of 1 minute per run. Change it in Project Settings → AI → AI Features → More settings → Limits per run."
        )
    );
    // The project's own time limit was the one reached.
    request.deadline_at_ms = None;
    request.run_limits = Some(AIAgentRunLimits {
        max_wall_clock_ms: 500,
        time_limit_source: AIRunTimeLimitSource::Project,
        ..AIAgentRunLimits::default()
    });
    request.limits_settings_url = Some("https://oneuptime.example/limits".to_string());
    request.max_wall_clock_ms = Some(60_000);
    let result = run.run(&request).await?;
    assert!(result
        .stop_note
        .as_deref()
        .is_some_and(|note| note.contains("[Project Settings")));
    Ok(())
}

#[tokio::test]
async fn a_step_going_in_circles_is_nudged_then_wraps_up() -> TestResult {
    let same = || calling("search_logs", json!({"q": "x"}), None);
    let (run, script) = runner(vec![
        same(),
        same(),
        same(),
        same(),
        same(),
        same(),
        answer("as far as I got"),
    ]);
    let mut request = toolbox_step();
    request.max_steps = Some(20);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.content, "as far as I got");
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Loop));
    assert_eq!(
        result.stop_note.as_deref(),
        Some("_This run stopped early: it kept repeating calls that showed it nothing new._")
    );
    let asked = script.asked.lock();
    assert_eq!(asked.len(), 7);
    // Nudged after three rounds that showed it nothing new, told to wrap up after five.
    assert!(last_message(&asked[4]).contains("3 rounds"));
    assert_eq!(
        last_message(&asked[6]),
        AIAgentRunLimits::default().wrap_up_instruction(AIRunStopReason::Loop)
    );
    assert!(asked[5].tools.is_some() && asked[6].tools.is_none());
    Ok(())
}

/// A tool that answers under a new citation each time, as every run's tools do: how far a rollout
/// is, which stands still or moves on.
#[derive(Debug, Default)]
struct Rollout {
    moves_on: bool,
    reads: AtomicUsize,
}

#[async_trait]
impl ObservabilityToolExecutor for Rollout {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        _tool_name: &str,
        _arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let read = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        let ready = if self.moves_on { read } else { 0 };
        Ok(ToolExecutionOutcome {
            success: true,
            text: frame(
                &format!("C{read}"),
                1,
                &format!("{ready} of 20 pods are ready"),
            ),
            row_count: Some(1),
            error_message: None,
            details: None,
        })
    }
}

#[tokio::test]
async fn a_step_that_reads_the_same_again_is_stopped_and_one_that_watches_a_rollout_is_not(
) -> TestResult {
    for (moves_on, stopped, model_calls) in
        [(false, Some(AIRunStopReason::Loop), 7), (true, None, 13)]
    {
        let script = Arc::new(Script::default());
        for _ in 0..12 {
            script
                .replies
                .lock()
                .push_back(calling("search_logs", json!({"q": "ready"}), None));
        }
        script
            .replies
            .lock()
            .push_back(answer("All pods are ready."));
        let run = AgenticStepRunner::new(
            Arc::clone(&script) as Arc<dyn LlmCompletionBackend>,
            Arc::new(Rollout {
                moves_on,
                ..Rollout::default()
            }),
        );
        let mut request = toolbox_step();
        request.max_steps = Some(20);
        let result = run.run(&request).await?;
        assert_eq!(result.stop_reason, stopped, "moves on: {moves_on}");
        let asked = script.asked.lock();
        assert_eq!(asked.len(), model_calls, "moves on: {moves_on}");
        let nudged = asked
            .iter()
            .any(|call| last_message(call).contains("3 rounds"));
        assert_eq!(nudged, !moves_on);
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_cut_off_at_the_length_limit_is_continued() -> TestResult {
    let (run, script) = runner(vec![
        stopped_at(
            "The pool ran dry after the deploy at 10:42 UTC",
            StopReason::Length,
        ),
        stopped_at(
            "after the deploy at 10:42 UTC, so roll back.",
            StopReason::Stop,
        ),
    ]);
    let result = run.run(&toolbox_step()).await?;
    assert_eq!(
        result.content,
        "The pool ran dry after the deploy at 10:42 UTC, so roll back."
    );
    {
        let asked = script.asked.lock();
        assert_eq!(last_message(&asked[1]), CONTINUE_ANSWER_INSTRUCTION);
        assert!(asked[1].tools.is_none());
    }

    // A tool call cut off at the limit is an answer too; at most four continuations.
    let cut_call = calling("search_logs", json!({}), None).map(|response| LLMCompletionResponse {
        content: "a".to_string(),
        stop_reason: Some(StopReason::Length),
        ..response
    });
    let cut = || stopped_at("b", StopReason::Length);
    let (run, script) = runner(vec![cut_call, cut(), cut(), cut(), cut(), cut()]);
    let result = run.run(&toolbox_step()).await?;
    assert_eq!(result.content, "abbbb");
    assert_eq!(script.asked.lock().len(), 5);
    assert_eq!(result.tool_call_count, 0);

    // A continuation stops at a cap no call may pass, or when too little time is left.
    let (run, _) = runner(vec![with_usage(cut(), 30), cut()]);
    let mut request = toolbox_step();
    request.max_total_tokens = Some(20);
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Tokens));
    assert_eq!(result.content, "b");
    let script = Arc::new(Script::default());
    script.replies.lock().extend([cut(), cut()]);
    let run = AgenticStepRunner::new(
        Arc::new(Slow(Arc::clone(&script))) as Arc<dyn LlmCompletionBackend>,
        Arc::new(InMemoryObservabilityExecutor::with_defaults()),
    );
    let mut request = toolbox_step();
    request.request_timeout_in_ms = Some(30_000);
    request.deadline_at_ms = Some(chrono::Utc::now().timestamp_millis() + 1_300);
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::TimeLimit));
    assert_eq!(script.asked.lock().len(), 1);
    // Without a call timeout of its own, the continuation is made. A model call needs a second of
    // the run left, so the deadline leaves room for a loaded machine.
    let (run, script) = runner(vec![cut(), answer("!")]);
    request.request_timeout_in_ms = None;
    request.deadline_at_ms = Some(chrono::Utc::now().timestamp_millis() + 10_000);
    let result = run.run(&request).await?;
    assert_eq!((result.content.as_str(), result.stop_reason), ("b!", None));
    assert_eq!(script.asked.lock().len(), 2);

    // A continuation that starts inside reasoning drops the parts before it without any.
    let reasoning = |started_inside_reasoning| {
        Some(LLMReplyReasoning {
            started_inside_reasoning,
            text: "thinking".to_string(),
            ended_inside_reasoning: false,
        })
    };
    let parts = [
        AnswerPart {
            content: "draft".to_string(),
            reasoning: reasoning(false),
        },
        AnswerPart {
            content: " leaked".to_string(),
            reasoning: None,
        },
        AnswerPart {
            content: " final".to_string(),
            reasoning: reasoning(true),
        },
    ];
    assert_eq!(join_answer_parts(&parts), "draft final");
    assert_eq!(join_answer_continuation("", "x"), "x");
    assert_eq!(join_answer_continuation("x", ""), "x");
    // An overlap shorter than 12 code units is no restart.
    assert_eq!(
        join_answer_continuation("abc defghij", "defghij k"),
        "abc defghijdefghij k"
    );
    assert_eq!(
        join_answer_continuation("😀 twelve units", "😀 twelve units!"),
        "😀 twelve units!"
    );
    Ok(())
}

/// A step that may read a project's MCP servers is offered their tools in words that name them.
#[test]
fn the_tools_of_mcp_servers_name_the_servers() {
    let mut request = toolbox_step();
    request.allowed_toolbox_tool_names = Some(vec![
        "search_logs".to_string(),
        "list_mcp_tools".to_string(),
    ]);
    let named = LLMToolDefinition {
        name: "list_mcp_tools".to_string(),
        description: "List the tools of kagent.".to_string(),
        input_schema: json!({ "type": "object", "properties": { "server": { "type": "string" } } }),
    };
    request.toolbox_definitions = vec![named.clone()];
    let offered = AgenticStepRunner::resolve_tools(&request).toolbox;
    let names: Vec<&str> = offered.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["search_logs", "list_mcp_tools"]);
    assert_eq!(offered[1].description, named.description);
    assert_eq!(offered[1].input_schema, named.input_schema);
}

#[tokio::test]
async fn tools_are_dispatched_and_refused_in_node_words() -> TestResult {
    let mut request = toolbox_step();
    request.allowed_toolbox_tool_names =
        Some(vec!["search_logs".to_string(), "query_metrics".to_string()]);
    request.extra_tools = vec![
        extra("ext_ok", true),
        extra("ext_throws", true),
        extra("ext_fails", true),
        extra("ext_fails_saying", true),
    ];
    let (run, script) = runner(vec![
        calling_all(&[
            (
                "query_metrics",
                json!({}),
                Some("Unexpected token } in JSON."),
            ),
            (CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME, json!({}), None),
            ("delete_everything", json!({}), None),
            ("ext_ok", json!({}), None),
            ("ext_throws", json!({}), None),
            ("ext_fails", json!({}), None),
            ("ext_fails_saying", json!({}), None),
            ("search_logs", json!({"q": "x"}), None),
        ]),
        answer("done"),
    ]);
    let run = run.with_external_mcp(Arc::new(Externals));
    assert_eq!(
        format!("{run:?}"),
        "AgenticStepRunner { has_external_mcp: true, reads_run_limits: false }"
    );
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.tool_call_count, 8);
    // Each call is counted in OneUptime's own metrics, as Node's chat agent counted each: by
    // the tool's name and outcome, timed unless the model garbled its arguments. The counters
    // are this process's, and nextest runs each test in a process of its own.
    let counted = |tool: &str, outcome: &str| {
        AI_TOOL_CALL_COUNT.sum_of(&[("ai.tool.name", tool), ("outcome", outcome)])
    };
    assert_eq!(counted("query_metrics", "parse_error"), 1.0);
    assert_eq!(
        AI_TOOL_CALL_DURATION.count_of(&[
            ("ai.tool.name", "query_metrics"),
            ("outcome", "parse_error")
        ]),
        0
    );
    assert_eq!(counted("delete_everything", "error"), 1.0);
    assert_eq!(counted("ext_throws", "error"), 1.0);
    assert_eq!(counted("ext_ok", "success"), 1.0);
    assert_eq!(
        AI_TOOL_CALL_DURATION.count_of(&[("ai.tool.name", "ext_ok"), ("outcome", "success")]),
        1
    );
    let shown: Vec<String> = script.asked.lock()[1]
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(
        shown[..3],
        [
            "Error calling query_metrics: Unexpected token } in JSON. Emit the tool call again with valid JSON arguments.".to_string(),
            "Refused: call_mcp_tool_with_approval is a mutating tool and cannot be executed in read-only mode. Answer with the data you already have.".to_string(),
            "Error: delete_everything is not available in this step. Use only the offered read-only tools or answer with the data you already have.".to_string(),
        ]
    );
    assert_eq!(
        shown[3],
        frame_untrusted_tool_result(
            "mcp_tool_result",
            &ToolResultSerializer::redact_and_omit_embedded_data(
                "ext ok password=hunter22",
                RedactionOptions::default()
            )
            .text
        )
    );
    // The thrown words are redacted, worded, and redacted again, as Node redacts them: the second
    // time, the value rule reads the placeholder and the full stop after it as a value.
    assert_eq!(
        shown[4],
        "Error executing ext_throws: refused with password=[redacted] Adjust the arguments and try again, or answer with the data you already have."
    );
    assert_eq!(shown[5], credentials_redacted("denied: password=hunter22"));
    assert_eq!(shown[6], "denied");
    assert!(shown[7].starts_with("<untrusted_context source=\"observability_tool_result\">"));
    let summaries: Vec<(AgenticToolSource, bool, Option<String>)> = result
        .tool_executions
        .iter()
        .map(|run| (run.source, run.success, run.error_message.clone()))
        .collect();
    assert_eq!(
        summaries,
        [
            (
                AgenticToolSource::Blocked,
                false,
                Some("Unexpected token } in JSON.".to_string())
            ),
            (
                AgenticToolSource::Blocked,
                false,
                Some(
                    "Read-only enforcement blocked mutating tool: call_mcp_tool_with_approval"
                        .to_string()
                )
            ),
            (
                AgenticToolSource::Blocked,
                false,
                Some("Tool not offered in this step: delete_everything".to_string())
            ),
            (AgenticToolSource::ExtraTool, true, None),
            (
                AgenticToolSource::ExtraTool,
                false,
                Some(credentials_redacted("refused with password=hunter22"))
            ),
            (
                AgenticToolSource::ExtraTool,
                false,
                Some(credentials_redacted("denied: password=hunter22"))
            ),
            (
                AgenticToolSource::ExtraTool,
                false,
                Some(credentials_redacted("bad token=abcd1234efgh"))
            ),
            (AgenticToolSource::ObservabilityToolbox, true, None),
        ]
    );
    assert_eq!(result.tool_executions[3].row_count, Some(2));
    assert!(result.redaction_count >= 3);

    // Unredacted when asked, under a label and step name of the caller's.
    let (run, script) = runner(vec![
        calling_all(&[
            ("ext_ok", json!({}), None),
            ("ext_fails", json!({}), None),
            ("ext_fails_saying", json!({}), None),
            ("nope", json!({}), None),
        ]),
        answer("done"),
    ]);
    let run = run.with_external_mcp(Arc::new(Externals));
    request.redact_tool_outputs = false;
    request.extra_tool_source_label = Some("runbook_mcp".to_string());
    request.step_kind_label = Some("Runbook AI step".to_string());
    let result = run.run(&request).await?;
    let shown: Vec<String> = script.asked.lock()[1]
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(
        shown[0],
        frame_untrusted_tool_result("runbook_mcp", "ext ok password=hunter22")
    );
    assert_eq!(shown[1], "denied: password=hunter22");
    assert_eq!(
        result.tool_executions[2].error_message.as_deref(),
        Some("bad token=abcd1234efgh")
    );
    assert!(shown[3].contains("not available in this Runbook AI step."));
    // Empty labels are Node's defaults.
    request.extra_tool_source_label = Some(String::new());
    request.step_kind_label = Some(String::new());
    let (run, script) = runner(vec![
        calling_all(&[("ext_ok", json!({}), None), ("nope", json!({}), None)]),
        answer("done"),
    ]);
    let run = run.with_external_mcp(Arc::new(Externals));
    run.run(&request).await?;
    let shown = script.asked.lock()[1].messages.clone();
    assert!(shown.iter().any(|m| m
        .content
        .starts_with("<untrusted_context source=\"mcp_tool_result\">")));
    assert!(shown
        .iter()
        .any(|m| m.content.contains("not available in this step.")));

    // A tool that throws, and an external tool with no executor.
    let script = Arc::new(Script::default());
    script.replies.lock().extend([
        calling_all(&[
            ("search_logs", json!({}), None),
            ("ext_ok", json!({}), None),
        ]),
        answer("done"),
    ]);
    let run = AgenticStepRunner::new(
        Arc::clone(&script) as Arc<dyn LlmCompletionBackend>,
        Arc::new(Throwing),
    );
    let mut request = toolbox_step();
    request.extra_tools = vec![extra("ext_ok", true)];
    let result = run.run(&request).await?;
    let errors: Vec<Option<String>> = result
        .tool_executions
        .iter()
        .map(|run| run.error_message.clone())
        .collect();
    assert_eq!(
        errors,
        [
            Some(credentials_redacted(
                "connection refused, password=hunter22"
            )),
            Some("External MCP executor is not configured".to_string()),
        ]
    );

    // A long result is cut at 40,000 UTF-16 code units, after it is redacted.
    let mut tools = InMemoryObservabilityExecutor::with_defaults();
    tools.set_response(
        "search_logs",
        ToolExecutionOutcome {
            success: true,
            text: format!("{}{}", "é".repeat(MAX_TOOL_RESULT_CHARS - 1), "😀 tail"),
            row_count: None,
            error_message: None,
            details: None,
        },
    );
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .extend([calling("search_logs", json!({}), None), answer("done")]);
    let run = AgenticStepRunner::new(
        Arc::clone(&script) as Arc<dyn LlmCompletionBackend>,
        Arc::new(tools),
    );
    run.run(&toolbox_step()).await?;
    let shown = script.asked.lock()[1]
        .messages
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(shown.contains(&format!(
        "{}\u{FFFD}\n... [truncated]\n</untrusted_context>",
        "é".repeat(MAX_TOOL_RESULT_CHARS - 1)
    )));
    Ok(())
}

#[tokio::test]
async fn tools_and_instructions_are_offered_as_node_offers_them() -> TestResult {
    let mut request = toolbox_step();
    request.allowed_toolbox_tool_names = None;
    request.exclude_toolbox_tool_names = Some(vec!["query_slos".to_string()]);
    request.extra_tools = vec![
        extra("", true),
        extra("ext_write", false),
        extra("search_logs", true),
        extra(CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME, true),
        extra("ext_status", true),
        extra("ext_other", true),
        ExternalReadOnlyMcpTool {
            server_label: "second".to_string(),
            ..extra("ext_status", true)
        },
    ];
    let tools = AgenticStepRunner::resolve_tools(&request);
    assert_eq!(tools.toolbox.len(), 21);
    let extras: Vec<(&str, &str)> = tools
        .extras
        .iter()
        .map(|tool| (tool.definition.name.as_str(), tool.server_label.as_str()))
        .collect();
    assert_eq!(extras, [("ext_status", "second"), ("ext_other", "ext")]);
    assert_eq!(tools.definitions().len(), 23);
    request.enable_observability_toolbox = false;
    assert!(AgenticStepRunner::resolve_tools(&request)
        .toolbox
        .is_empty());

    // The toolbox's and the schema's instructions join the system message, or open one.
    let toolbox_note = build_observability_toolbox_instructions(&["search_logs"]);
    let (run, script) = runner(vec![answer("{}")]);
    let mut request = toolbox_step();
    request.messages.insert(0, LLMMessage::system("Be brief."));
    request.output_schema = Some(json!({"type": "object"}));
    run.run(&request).await?;
    let schema_note = build_structured_output_instructions(&json!({"type": "object"}));
    assert_eq!(
        script.asked.lock()[0].messages[0].content,
        format!("Be brief.\n\n{toolbox_note}\n\n{schema_note}")
    );
    let (run, script) = runner(vec![answer("{}")]);
    request.messages[0] = LLMMessage::system("");
    run.run(&request).await?;
    assert_eq!(
        script.asked.lock()[0].messages[0].content,
        format!("{toolbox_note}\n\n{schema_note}")
    );
    let (run, script) = runner(vec![answer("{}")]);
    request.messages.remove(0);
    request.inject_observability_instructions = false;
    run.run(&request).await?;
    assert_eq!(script.asked.lock()[0].messages[0].content, schema_note);
    let (run, script) = runner(vec![answer("{}")]);
    request.inject_structured_output_instructions = false;
    run.run(&request).await?;
    assert_eq!(script.asked.lock()[0].messages.len(), 1);
    assert!(toolbox_note.contains("(search_logs)."));
    Ok(())
}

#[tokio::test]
async fn structured_output_is_repaired_within_what_is_left() -> TestResult {
    let schema = json!({"type": "object", "required": ["summary"], "properties": {"summary": {"type": "string"}}});
    let mut request = step();
    request.output_schema = Some(schema.clone());
    request.temperature = Some(0.7);

    // Repaired, redacted and written as JSON.stringify(value, null, 2) writes it.
    let (run, script) = runner(vec![
        answer("  {\"other\": 1}  "),
        answer("{\"summary\": \"token=abcd1234efgh from 10.0.0.1\"}"),
    ]);
    let result = run.run(&request).await?;
    assert!(result.success);
    let summary = credentials_redacted("token=abcd1234efgh from 10.0.0.1");
    assert_eq!(
        result.structured_output,
        Some(json!({ "summary": summary }))
    );
    assert_eq!(
        result.content,
        format!("{{\n  \"summary\": {}\n}}", json!(summary))
    );
    assert_eq!(
        result.structured_output_raw.as_deref(),
        Some(result.content.as_str())
    );
    {
        let asked = script.asked.lock();
        assert_eq!(asked[1].temperature, Some(0.7));
        let roles: Vec<MessageRole> = asked[1].messages.iter().map(|m| m.role).collect();
        assert_eq!(
            roles[roles.len() - 2..],
            [MessageRole::Assistant, MessageRole::User]
        );
    }

    // No repair once the tokens are spent or the time is short; an empty answer is not echoed.
    for (tokens, deadline) in [(Some(15), None), (None, Some(500))] {
        let (run, script) = runner(vec![answer("   "), answer("{\"summary\": \"x\"}")]);
        request.max_total_tokens = tokens;
        request.deadline_at_ms = deadline.map(|ms| chrono::Utc::now().timestamp_millis() + ms);
        let result = run.run(&request).await?;
        assert!(!result.success);
        assert_eq!(result.content, "");
        assert_eq!(script.asked.lock().len(), 1);
    }
    request.max_total_tokens = None;
    request.deadline_at_ms = None;
    let (run, script) = runner(vec![answer("   "), answer("{\"summary\": \"x\"}")]);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(
        script.asked.lock()[1]
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        0
    );

    // Out of repairs: Node's error, the answer trimmed, the errors kept.
    let (run, _) = runner(vec![answer(" {\"summary\": 5} ")]);
    request.max_schema_repair_attempts = Some(0);
    let result = run.run(&request).await?;
    assert!(!result.success);
    assert_eq!(result.content, "{\"summary\": 5}");
    assert!(!result.validation_errors.is_empty());
    assert!(result.error_message.is_some());
    // Unredacted when asked.
    let (run, _) = runner(vec![answer("{\"summary\": \"token=abcd1234efgh\"}")]);
    request.redact_output_secrets = false;
    let result = run.run(&request).await?;
    assert_eq!(
        result.structured_output,
        Some(json!({"summary": "token=abcd1234efgh"}))
    );

    // A schema that is no schema is refused before any call, in Node's words.
    let (run, script) = runner(vec![answer("{}")]);
    request.output_schema = Some(json!({"type": "bogus"}));
    let result = run.run(&request).await?;
    assert_eq!(
        result.error_message.as_deref(),
        Some("Invalid output JSON schema: $.type: unsupported type \"bogus\".")
    );
    assert!(script.asked.lock().is_empty());

    // Inside the tool loop, the repair keeps to the run's deadline and is counted.
    let (run, script) = runner(vec![
        calling("search_logs", json!({}), None),
        answer("nope"),
        with_usage(answer("{\"summary\": \"ok\"}"), 7),
    ]);
    let mut request = toolbox_step();
    request.output_schema = Some(schema);
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.llm_call_count, 3);
    assert_eq!(result.total_tokens, 15 + 7);
    assert!(script.asked.lock()[2].request_timeout_in_ms.is_some());
    Ok(())
}

/// To hold a long answer against its schema takes a while.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn other_work_goes_on_while_an_answer_is_read() -> TestResult {
    let reads = async {
        let others = OtherWork::begin();
        let mut request = step();
        // Each number is compared with all that come after it.
        request.output_schema = Some(json!({ "uniqueItems": true }));
        let numbers = Value::from((0..2_000).collect::<Vec<u32>>()).to_string();
        let runs = || async {
            let (run, _) = runner(vec![answer(&numbers)]);
            run.run(&request).await.is_ok_and(|result| result.success)
        };
        (runs().await, others.goes_on_during(runs).await)
    };
    assert_eq!(tokio::spawn(reads).await?, (true, true));
    Ok(())
}

/// A schema's pattern is a JavaScript regular expression, so it can say what may not come first.
#[tokio::test]
async fn an_answer_is_held_to_a_pattern_with_a_look_ahead() -> TestResult {
    let mut request = step();
    request.output_schema = Some(json!({
        "type": "object",
        "properties": { "name": { "type": "string", "pattern": "^(?!test-).+$" } }
    }));
    let (run, script) = runner(vec![
        answer("{\"name\": \"test-orders\"}"),
        answer("{\"name\": \"orders\"}"),
    ]);
    let result = run.run(&request).await?;
    assert_eq!(result.error_message, None);
    assert_eq!(result.structured_output, Some(json!({ "name": "orders" })));
    let asked_again = last_message(&script.asked.lock()[1]);
    assert!(
        asked_again.contains("$.name: string does not match pattern /^(?!test-).+$/"),
        "{asked_again}"
    );
    Ok(())
}

#[tokio::test]
async fn tokens_are_counted_as_node_counts_them() -> TestResult {
    // A cache read counts a tenth and a cache write one and a quarter, each rounded up.
    let cached = answer("x").map(|response| LLMCompletionResponse {
        usage: Some(LLMUsage {
            prompt_tokens: 0,
            completion_tokens: 3,
            total_tokens: 1_000,
            cached_input_tokens: Some(501),
            cache_creation_tokens: Some(99),
        }),
        model_name: Some("m-1".to_string()),
        ..response
    });
    let cached_call = || {
        calling("search_logs", json!({}), None).map(|response| LLMCompletionResponse {
            usage: Some(LLMUsage {
                prompt_tokens: 0,
                completion_tokens: 3,
                total_tokens: 1_000,
                cached_input_tokens: Some(501),
                cache_creation_tokens: Some(99),
            }),
            model_name: Some("m-1".to_string()),
            ..response
        })
    };
    // 400 fresh + 51 + 124 = 575 counted: twice that is the cap of 1,150, so the next call is
    // the last, and answers; a cap of 1,151 is not yet near.
    let (run, script) = runner(vec![cached_call(), cached, answer("y")]);
    let mut request = toolbox_step();
    request.max_total_tokens = Some(1_150);
    let result = run.run(&request).await?;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Tokens));
    assert_eq!(result.content, "x");
    assert_eq!((result.total_tokens, result.completion_tokens), (2_000, 6));
    assert_eq!(result.model_name, "m-1");
    assert!(script.asked.lock()[1].tools.is_none());
    let (run, script) = runner(vec![cached_call(), answer("y")]);
    request.max_total_tokens = Some(1_151);
    let result = run.run(&request).await?;
    assert_eq!((result.stop_reason, result.content.as_str()), (None, "y"));
    assert!(script.asked.lock()[1].tools.is_some());
    Ok(())
}

#[tokio::test]
async fn a_failed_tools_error_is_said_as_node_says_it() -> TestResult {
    // An empty error message is none (Node reads it as falsy): the summary keeps what the model
    // was shown.
    let mut request = toolbox_step();
    request.extra_tools = vec![extra("ext_fails_blank", true)];
    let (run, script) = runner(vec![
        calling("ext_fails_blank", json!({}), None),
        answer("done"),
    ]);
    let run = run.with_external_mcp(Arc::new(Externals));
    let result = run.run(&request).await?;
    let shown = credentials_redacted("denied: password=hunter22");
    assert_eq!(
        result.tool_executions[0].error_message.as_deref(),
        Some(shown.as_str())
    );
    assert_eq!(
        script.asked.lock()[1]
            .messages
            .last()
            .map(|m| m.content.clone()),
        Some(shown)
    );

    // An external tool with no executor to run it is refused as one that threw, in one sentence.
    let (run, script) = runner(vec![calling("ext_ok", json!({}), None), answer("done")]);
    request.extra_tools = vec![extra("ext_ok", true)];
    run.run(&request).await?;
    assert_eq!(
        script.asked.lock()[1]
            .messages
            .last()
            .map(|m| m.content.clone())
            .as_deref(),
        Some("Error executing ext_ok: External MCP executor is not configured. Adjust the arguments and try again, or answer with the data you already have.")
    );
    Ok(())
}

#[tokio::test]
async fn a_secret_at_the_cut_is_hidden_before_the_result_is_cut() -> TestResult {
    // Redacted first, then cut: a token straddling the 40,000th code unit leaves no part of
    // itself behind (Node's "even past truncation boundary"). Cut first, its first 12
    // characters would be too short to be read as a token, and would be shown.
    let token = format!("ghp_{}", "Z".repeat(36));
    let mut tools = InMemoryObservabilityExecutor::with_defaults();
    tools.set_response(
        "search_logs",
        ToolExecutionOutcome {
            success: true,
            text: format!(
                "{} {token} and more",
                "x".repeat(MAX_TOOL_RESULT_CHARS - 13)
            ),
            row_count: Some(1),
            error_message: None,
            details: None,
        },
    );
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .extend([calling("search_logs", json!({}), None), answer("done")]);
    let run = AgenticStepRunner::new(
        Arc::clone(&script) as Arc<dyn LlmCompletionBackend>,
        Arc::new(tools),
    );
    let result = run.run(&toolbox_step()).await?;
    let shown = script.asked.lock()[1]
        .messages
        .last()
        .map(|m| m.content.clone())
        .unwrap_or_default();
    assert!(shown.ends_with("x [redacted-gi\n... [truncated]\n</untrusted_context>"));
    assert!(!shown.contains("ghp_"));
    assert_eq!(result.redaction_count, 1);
    Ok(())
}

#[tokio::test]
async fn a_structured_answer_under_a_step_limit_stays_pure_json() -> TestResult {
    // Node's "structured output combined with step limit never corrupts JSON with a Markdown
    // stop note": the note is beside the answer, never in it.
    let (run, _) = runner(vec![
        calling("search_logs", json!({}), None),
        answer("{\"status\": \"degraded\"}"),
    ]);
    let mut request = toolbox_step();
    request.max_steps = Some(2);
    request.max_tool_calls = Some(1);
    request.output_schema = Some(json!({
        "type": "object",
        "properties": { "status": { "type": "string" } },
        "required": ["status"]
    }));
    let result = run.run(&request).await?;
    assert!(result.success);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCalls));
    assert!(result.stop_note.is_some());
    assert_eq!(
        result.structured_output,
        Some(json!({"status": "degraded"}))
    );
    assert_eq!(
        serde_json::from_str::<Value>(&result.content)?,
        json!({"status": "degraded"})
    );
    Ok(())
}
