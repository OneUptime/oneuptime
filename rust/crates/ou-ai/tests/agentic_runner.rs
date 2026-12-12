//! AgenticStepRunner's paths: limits, provider errors, the loop detector,
//! tool dispatch and the structured-output repair loop. The runner is a
//! loose port of packages/Common/Server/Utils/AI/AgenticStepRunner.ts (its
//! messages are its own), so these pin what each path decides: whether the
//! step succeeds, what it counts, and which tool source answered.

use async_trait::async_trait;
use ou_ai::*;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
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
    Ok(LLMCompletionResponse {
        content: content.to_string(),
        tool_calls: None,
        stop_reason: Some(StopReason::Stop),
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
    Ok(LLMCompletionResponse {
        content: String::new(),
        tool_calls: Some(vec![LLMToolCall {
            id: "call-1".to_string(),
            name: name.to_string(),
            arguments: match arguments {
                Value::Object(map) => map,
                _ => Map::new(),
            },
            arguments_parse_error: parse_error.map(ToString::to_string),
        }]),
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

#[tokio::test]
async fn a_step_without_a_schema_answers_or_stops() -> TestResult {
    // A schema that is no object is refused before the model is asked.
    let (run, script) = runner(vec![]);
    let mut request = step();
    request.output_schema = Some(json!("not a schema"));
    let result = run.run(&request).await;
    assert!(!result.success && result.error_message.is_some());
    assert_eq!(result.llm_call_count, 0);
    assert!(script.asked.lock().is_empty());
    assert!(format!("{run:?}").contains("has_external_mcp: false"));

    // A plain answer, within the caller's own run limits.
    let (run, _) = runner(vec![answer("All quiet.")]);
    let mut request = step();
    request.run_limits = Some(AIAgentRunLimits {
        max_wall_clock_ms: 60_000,
        max_model_calls: Some(5),
        max_tool_calls: Some(5),
        max_total_tokens: None,
    });
    let result = run.run(&request).await;
    assert!(result.success);
    assert_eq!(
        (result.content.as_str(), result.total_tokens),
        ("All quiet.", 15)
    );

    // Out of model calls before an answer: stopped, not a success.
    let (run, _) = runner(vec![
        calling("search_logs", json!({}), None),
        calling("search_logs", json!({"q": 2}), None),
    ]);
    let mut request = step();
    request.enable_observability_toolbox = true;
    request.max_steps = Some(1);
    let result = run.run(&request).await;
    assert!(!result.success);
    assert_eq!(result.stop_reason, Some(AIRunStopReason::ModelCallLimit));
    assert_eq!(
        result.error_message.as_deref(),
        Some("stopped due to ModelCallLimit")
    );

    // The provider failing ends the step with its error.
    let (run, _) = runner(vec![Err(LlmError::Transport("reset".to_string()))]);
    let result = run.run(&step()).await;
    assert!(!result.success);
    assert_eq!(
        result.error_message.as_deref(),
        Some("LLM provider transport error: reset")
    );
    Ok(())
}

#[tokio::test]
async fn the_loop_detector_nudges_then_stops_a_step_going_nowhere() -> TestResult {
    let same = || calling("search_logs", json!({"q": "x"}), None);
    let (run, script) = runner(vec![same(), same(), same(), same(), same(), same(), same()]);
    let mut request = step();
    request.enable_observability_toolbox = true;
    request.max_steps = Some(20);
    let result = run.run(&request).await;
    assert_eq!(result.stop_reason, Some(AIRunStopReason::Loop));
    assert!(result.content.contains("5 rounds"), "{}", result.content);
    // The nudge went to the model after the third round without progress.
    let asked = script.asked.lock();
    let nudged = asked.iter().any(|req| {
        req.messages
            .iter()
            .any(|m| m.role == MessageRole::User && m.content.contains("3 rounds"))
    });
    assert!(nudged);
    Ok(())
}

#[tokio::test]
async fn tools_are_dispatched_to_their_source_or_refused() -> TestResult {
    let (run, _) = runner(vec![
        calling(
            "query_logs",
            json!({}),
            Some("Tool arguments were malformed JSON and could not be parsed."),
        ),
        calling(
            READ_TOOL_OUTPUT_TOOL_NAME,
            json!({"outputId": "out-9"}),
            None,
        ),
        calling("ext_lookup", json!({}), None),
        calling("delete_everything", json!({}), None),
        answer("Done."),
    ]);
    let mut request = step();
    request.redact_tool_outputs = false;
    request.extra_tools = vec![ExternalReadOnlyMcpTool {
        definition: LLMToolDefinition {
            name: "ext_lookup".to_string(),
            description: "Look up".to_string(),
            input_schema: json!({"type": "object"}),
        },
        server_label: "cmdb".to_string(),
        is_read_only: true,
    }];
    let result = run.run(&request).await;
    assert!(result.success);
    let sources: Vec<(AgenticToolSource, bool)> = result
        .tool_executions
        .iter()
        .map(|e| (e.source, e.success))
        .collect();
    assert_eq!(
        sources,
        vec![
            (AgenticToolSource::Blocked, false),
            (AgenticToolSource::OutputPager, false),
            // No external executor attached: the call fails, it is not run.
            (AgenticToolSource::ExtraTool, false),
            (AgenticToolSource::Blocked, false),
        ]
    );
    assert_eq!(
        result.tool_executions[2].error_message.as_deref(),
        Some("External MCP executor is not configured.")
    );
    Ok(())
}

#[tokio::test]
async fn structured_output_is_repaired_or_refused() -> TestResult {
    let schema = json!({"type": "object", "properties": {"severity": {"type": "string"}}, "required": ["severity"]});

    // No JSON and no repairs allowed: refused.
    let (run, _) = runner(vec![answer("no json here")]);
    let mut request = step();
    request.output_schema = Some(schema.clone());
    request.max_schema_repair_attempts = Some(0);
    let result = run.run(&request).await;
    assert!(!result.success);
    assert_eq!(
        result.error_message.as_deref(),
        Some("AI response did not contain valid JSON matching the output schema.")
    );

    // JSON that fails the schema, no repairs allowed: refused with errors.
    let (run, _) = runner(vec![answer(r#"{"other": 1}"#)]);
    let result = run.run(&request).await;
    assert_eq!(
        result.error_message.as_deref(),
        Some("AI structured output failed JSON Schema validation: $.severity: required property is missing")
    );
    assert!(!result.validation_errors.is_empty());

    // A repair that fails at the provider ends the step.
    let (run, _) = runner(vec![
        answer("no json"),
        Err(LlmError::Transport("reset".to_string())),
    ]);
    request.max_schema_repair_attempts = Some(1);
    let result = run.run(&request).await;
    assert!(result
        .error_message
        .as_deref()
        .is_some_and(|m| m.starts_with("schema repair call failed")));

    // A repair that answers in shape succeeds.
    let (run, _) = runner(vec![
        answer(r#"{"other": 1}"#),
        answer(r#"{"severity": "high"}"#),
    ]);
    let result = run.run(&request).await;
    assert!(result.success);
    assert_eq!(result.structured_output, Some(json!({"severity": "high"})));
    assert_eq!(result.schema_repair_attempts, 1);
    // The answer is the value, indented as JSON.stringify(value, null, 2).
    assert_eq!(result.content, "{\n  \"severity\": \"high\"\n}");
    assert_eq!(
        result.structured_output_raw.as_deref(),
        Some(result.content.as_str())
    );

    // A blank answer is not sent back to the model with the repair turn.
    let (run, script) = runner(vec![answer(" "), answer(r#"{"severity": "low"}"#)]);
    let result = run.run(&request).await;
    assert!(result.success);
    let asked = script.asked.lock();
    let repair_turns = &asked[1].messages;
    assert!(!repair_turns
        .iter()
        .any(|m| m.role == MessageRole::Assistant));
    assert!(repair_turns.iter().any(|m| m.content.starts_with(
        "Your previous response could not be accepted as valid structured JSON: AI response was empty"
    )));
    drop(asked);

    // No repair once the run's tokens are spent.
    let (run, script) = runner(vec![answer("no json"), answer(r#"{"severity": "low"}"#)]);
    request.run_limits = Some(AIAgentRunLimits {
        max_wall_clock_ms: 60_000,
        max_model_calls: None,
        max_tool_calls: None,
        max_total_tokens: Some(15),
    });
    let result = run.run(&request).await;
    assert!(!result.success);
    assert_eq!(
        (result.schema_repair_attempts, result.llm_call_count),
        (0, 1)
    );
    assert_eq!(result.content, "no json");
    assert_eq!(script.asked.lock().len(), 1);
    Ok(())
}

/// An external read-only tool that answers.
#[derive(Debug)]
struct Cmdb;

#[async_trait]
impl ExternalMcpToolExecutor for Cmdb {
    async fn execute_external_tool(
        &self,
        tool: &ExternalReadOnlyMcpTool,
        _arguments: &Map<String, Value>,
    ) -> ToolExecutionOutcome {
        ToolExecutionOutcome {
            success: true,
            text: format!("{} owner: team-a", tool.definition.name),
            row_count: Some(1),
            error_message: None,
        }
    }
}

#[tokio::test]
async fn long_tool_output_is_paged_and_read_back() -> TestResult {
    let (run, script) = runner(vec![
        calling("search_logs", json!({}), None),
        calling(
            READ_TOOL_OUTPUT_TOOL_NAME,
            json!({"outputId": "out-1", "offset": 10}),
            None,
        ),
        calling("ext_lookup", json!({}), None),
        answer("Done."),
    ]);
    let run = run.with_external_mcp(Arc::new(Cmdb));
    let mut request = step();
    request.enable_observability_toolbox = true;
    request.tool_output_page_chars = 10;
    request.extra_tools = vec![ExternalReadOnlyMcpTool {
        definition: LLMToolDefinition {
            name: "ext_lookup".to_string(),
            description: "Look up".to_string(),
            input_schema: json!({"type": "object"}),
        },
        server_label: "cmdb".to_string(),
        is_read_only: true,
    }];
    let result = run.run(&request).await;
    assert!(result.success);
    let sources: Vec<(AgenticToolSource, bool)> = result
        .tool_executions
        .iter()
        .map(|e| (e.source, e.success))
        .collect();
    assert_eq!(
        sources,
        vec![
            (AgenticToolSource::ObservabilityToolbox, true),
            (AgenticToolSource::OutputPager, true),
            (AgenticToolSource::ExtraTool, true),
        ]
    );
    // The pager's tool is offered once an output was stored, not before.
    let asked = script.asked.lock();
    let offers = |i: usize| {
        asked[i]
            .tools
            .iter()
            .flatten()
            .any(|t| t.name == READ_TOOL_OUTPUT_TOOL_NAME)
    };
    assert!(!offers(0) && offers(1) && offers(2));
    Ok(())
}

#[tokio::test]
async fn a_repair_without_usage_counts_no_tokens() -> TestResult {
    let mut repaired = answer(r#"{"severity": "high"}"#)?;
    repaired.usage = None;
    let (run, _) = runner(vec![answer("no json"), Ok(repaired)]);
    let mut request = step();
    request.output_schema = Some(json!({"type": "object", "required": ["severity"]}));
    let result = run.run(&request).await;
    assert!(result.success);
    assert_eq!((result.total_tokens, result.llm_call_count), (15, 2));
    Ok(())
}
