//! Server-mediated `InHouseCodeAgent` and `WorkspaceToolRuntime`.

mod after_change;
mod narration;
mod workspace_tools;

pub(in crate::code_agent) use workspace_tools::io_error;
pub(crate) use workspace_tools::walk_files_in_workspace;
pub use workspace_tools::{describe_command_timeout, WorkspaceToolRuntime};

use super::*;
use crate::code_agent::repository_profile::repository_profile;
use crate::code_agent_context::{
    compact, describe as describe_compaction, measure_context_chars, shrink_context_size,
    ContextSize, ContextState,
};
use crate::code_agent_retry::{
    decide, describe_error, is_context_window_error, is_request_too_large,
};
use crate::code_agent_tools::{
    apply_edits, build_system_prompt, code_agent_tool_definitions, command_max_seconds,
    describe_command_timed_out, describe_edit, find_files, git_command, list_directory,
    optional_str, parse_plan, plural, read_file_window, read_repository_instructions,
    read_tool_output, refuse_unreadable, render_plan, repository_files,
    requested_command_timeout_seconds, search_files, shorten_tool_output, CodeAgentRunLimits,
    PlanStep, RunStop, RunStopReason, SavedOutputs, SystemPromptOptions, CODE_AGENT_BEGIN,
};
use crate::code_fix_git::{git_changed_files, GIT_DEFAULT_TIMEOUT};
use crate::code_fix_log::CodeFixTaskLog;
use crate::governance::SecretRedactor;
use crate::runner_git::WorkingCopy;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fmt;
use std::fs;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use workspace_tools::*;

// ============================================================================
// Server-Mediated InHouseCodeAgent & Workspace Tool Runtime
// ============================================================================

/// Unified LLM message exchanged via `/api/ai-agent-data/llm-completion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmMessage {
    /// Role: `"system"`, `"user"`, `"assistant"`, or `"tool"`.
    pub role: String,
    /// Text content.
    pub content: String,
    /// Optional tool calls requested by the assistant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<LlmToolCall>,
    /// Optional tool call ID for `"tool"` role messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// LLM tool call request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmToolCall {
    /// Call ID.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Parsed JSON arguments.
    pub arguments: Value,
}

/// Tool schema definition sent to `/api/ai-agent-data/llm-completion`.
///
/// Serializes both `parameters` (Rust server) and `inputSchema` (Node 18.7.6 server) so a newer
/// Runner works against servers that have not been updated yet (#21731).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmToolDefinition {
    /// Tool name.
    pub name: String,
    /// Short description.
    pub description: String,
    /// JSON Schema parameters.
    #[serde(alias = "inputSchema")]
    pub parameters: Value,
}

impl Serialize for LlmToolDefinition {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("description", &self.description)?;
        map.serialize_entry("parameters", &self.parameters)?;
        map.serialize_entry("inputSchema", &self.parameters)?;
        map.end()
    }
}

/// Response from server-mediated `/api/ai-agent-data/llm-completion`.
///
/// Reads both the Rust server's top-level `{ content, toolCalls }` shape and the Node 18.7.6
/// server's nested `{ message: { content, toolCalls } }` shape (#21731).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCompletionResponse {
    /// Assistant message text.
    pub content: String,
    /// Requested tool calls (empty when assistant finished).
    #[serde(default)]
    pub tool_calls: Vec<LlmToolCall>,
    /// The run's limits and what it has used, when the server says them with the answer
    /// (Node's `CodeAgentRunLimits`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Value>,
    /// How many tokens one request to the model may hold, prompt and answer together, when the
    /// server can tell (`contextWindowTokens`, Node's `LLMContextWindow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLlmCompletionMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<LlmToolCall>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireLlmCompletionResponse {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<LlmToolCall>>,
    #[serde(default)]
    message: Option<WireLlmCompletionMessage>,
    #[serde(default)]
    limits: Option<Value>,
    #[serde(default)]
    context_window_tokens: Option<u64>,
}

impl<'de> Deserialize<'de> for LlmCompletionResponse {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = WireLlmCompletionResponse::deserialize(deserializer)?;
        let has_top_content = wire.content.is_some();
        let has_top_tools = wire.tool_calls.is_some();
        if !has_top_content && !has_top_tools && wire.message.is_none() {
            return Err(serde::de::Error::missing_field("content"));
        }
        let (msg_content, msg_tool_calls) = match wire.message {
            Some(msg) => (msg.content, Some(msg.tool_calls)),
            None => (None, None),
        };
        Ok(Self {
            content: wire.content.or(msg_content).unwrap_or_default(),
            tool_calls: wire.tool_calls.or(msg_tool_calls).unwrap_or_default(),
            limits: wire.limits,
            context_window_tokens: wire.context_window_tokens,
        })
    }
}

/// The size a conversation is kept under when the server cannot tell the model's window
/// (Node's `DEFAULT_MAX_CONTEXT_CHARS`).
pub const DEFAULT_MAX_CONTEXT_CHARS: usize = 300_000;
/// The least a conversation is kept under (`MIN_CONTEXT_CHARS`).
pub const MIN_CONTEXT_CHARS: usize = 24_000;
/// The most a conversation is kept under, however large the window
/// (`MAX_CODE_AGENT_CONTEXT_CHARS`): every call sends all of it again, so past this a long task
/// costs more with each call than a re-read saves. Twice the default, about 200,000 tokens.
pub const MAX_CODE_AGENT_CONTEXT_CHARS: usize = 2 * DEFAULT_MAX_CONTEXT_CHARS;
/// About how many characters a token holds, counted low: code and JSON hold fewer than prose
/// (`CHARS_PER_TOKEN`).
pub const CHARS_PER_TOKEN: u64 = 3;
/// The share of what is left of the window, once the answer has its room, that the
/// conversation and the tool definitions may fill: the rest is room for a count of characters
/// that was off (`CONTEXT_WINDOW_SHARE`).
pub const CONTEXT_WINDOW_SHARE: f64 = 0.85;
/// The most one model call may write: the server's own most (`MAX_ANSWER_TOKENS`).
pub const MAX_ANSWER_TOKENS: u64 = 16_384;
/// The least room a small window keeps for the answer (`MIN_ANSWER_TOKENS`).
pub const MIN_ANSWER_TOKENS: u64 = 1_024;

/// The most tokens one call asks the model to write (`getAnswerTokensForWindow`):
/// [`MAX_ANSWER_TOKENS`], or a quarter of a window too small to keep that much room, so the
/// prompt still has three quarters of it.
pub fn answer_tokens_for_window(context_window_tokens: u64) -> u64 {
    (context_window_tokens / 4).clamp(MIN_ANSWER_TOKENS, MAX_ANSWER_TOKENS)
}

/// The size to keep a conversation under for a model whose window holds
/// `context_window_tokens` (`getContextSizeForWindow`): the window less the room for the
/// answer, in characters, a share of it, less what the tool definitions take - never under
/// [`MIN_CONTEXT_CHARS`], never over [`MAX_CODE_AGENT_CONTEXT_CHARS`].
pub fn context_chars_for_window(context_window_tokens: u64, tool_definition_chars: usize) -> usize {
    let answer_tokens = answer_tokens_for_window(context_window_tokens);
    let prompt_chars = context_window_tokens
        .saturating_sub(answer_tokens)
        .saturating_mul(CHARS_PER_TOKEN);
    let shared = (prompt_chars as f64 * CONTEXT_WINDOW_SHARE).floor();
    let chars = shared - tool_definition_chars as f64;
    if chars <= MIN_CONTEXT_CHARS as f64 {
        MIN_CONTEXT_CHARS
    } else if chars >= MAX_CODE_AGENT_CONTEXT_CHARS as f64 {
        MAX_CODE_AGENT_CONTEXT_CHARS
    } else {
        // Between the two bounds, so a whole number that fits.
        chars as usize
    }
}

/// `number` with a comma between each three digits, as `toLocaleString("en-US")` writes it.
pub(crate) fn with_thousands(number: u64) -> String {
    let digits = number.to_string();
    let mut written = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            written.push(',');
        }
        written.push(digit);
    }
    written
}

/// What one model call asks besides its conversation and its tools (Node's `llmCompletion`
/// data).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LlmCallOptions {
    /// The most tokens the model may write (`maxTokens`): a small window's room for the answer
    /// (Node's `getAnswerTokens`), the server's most when none.
    pub max_tokens: Option<u64>,
    /// How long the call may take before it is given up (`timeoutInMs`): until the task's last
    /// call would be late (Node's `getCompletionTimeoutMs`), the client's own when none.
    pub timeout: Option<Duration>,
}

/// Server-mediated transport trait for `InHouseCodeAgent`.
/// In production this wraps `CodeFixBackendClient` — the Runner NEVER holds LLM provider keys.
#[async_trait]
pub trait CodeAgentServer: Send + Sync + std::fmt::Debug {
    /// Proxies one LLM completion through OneUptime server `/api/ai-agent-data/llm-completion`.
    async fn llm_completion(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError>;

    /// [`Self::llm_completion`], with what else the call asks ([`LlmCallOptions`]).
    async fn llm_completion_within(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
        options: LlmCallOptions,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        let _ = options;
        self.llm_completion(task_id, messages, tools).await
    }

    /// Tells the server the run is still working (Node's `keepRunAlive`), while the agent waits
    /// to make a failed model call again or a command runs, so the stale-run sweeper does not
    /// fail it. A failure is dropped: the next one tries again.
    async fn keep_run_alive(&self, task_id: &str) {
        let _ = task_id;
    }

    /// What production telemetry the run is offered: none, unless the server has some.
    async fn telemetry_tools(&self, task_id: &str) -> Result<TelemetryToolsOffer, CodeAgentError> {
        let _ = task_id;
        Ok(TelemetryToolsOffer::default())
    }

    /// Runs one of the production telemetry tools the run was offered.
    async fn run_telemetry_tool(
        &self,
        task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<TelemetryToolAnswer, CodeAgentError> {
        let _ = (task_id, arguments);
        Err(CodeAgentError::Refused(format!(
            "{tool_name} is not available to this run."
        )))
    }

    /// Opens a pull request via server-mediated `/api/ai-agent-data/open-pull-request`.
    async fn open_pull_request(
        &self,
        req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError>;
}

#[async_trait]
impl CodeAgentServer for CodeFixBackendClient {
    async fn llm_completion(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        CodeFixBackendClient::llm_completion(self, task_id, messages, tools).await
    }

    async fn llm_completion_within(
        &self,
        task_id: &str,
        messages: &[LlmMessage],
        tools: &[LlmToolDefinition],
        options: LlmCallOptions,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        CodeFixBackendClient::llm_completion_within(self, task_id, messages, tools, options).await
    }

    async fn keep_run_alive(&self, task_id: &str) {
        if let Err(error) = self.update_task_status(task_id, "InProgress", None).await {
            tracing::debug!(
                "Could not tell the server the run is still working; the next keep-alive tries again: {error}"
            );
        }
    }

    async fn telemetry_tools(&self, task_id: &str) -> Result<TelemetryToolsOffer, CodeAgentError> {
        self.get_telemetry_tools(task_id).await
    }

    async fn run_telemetry_tool(
        &self,
        task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<TelemetryToolAnswer, CodeAgentError> {
        CodeFixBackendClient::run_telemetry_tool(self, task_id, tool_name, arguments).await
    }

    async fn open_pull_request(
        &self,
        req: &OpenPullRequestRequest,
    ) -> Result<String, CodeAgentError> {
        let v = CodeFixBackendClient::open_pull_request(self, req).await?;
        Ok(v.get("pullRequestUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }
}

/// Outcome of a full `InHouseCodeAgent::run` session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeAgentRunOutcome {
    /// Final assistant summary text.
    pub summary: String,
    /// Number of server-mediated LLM turns executed.
    pub turns: usize,
    /// Whether the loop detector terminated the run early.
    pub stopped_by_loop_detector: bool,
    /// Optional loop detector stop reason.
    pub loop_stop_reason: Option<String>,
    /// Question posed if `ask_question` terminated the run.
    pub asked_question: Option<String>,
    /// Whether a test reproduced the problem before the fix; none where nothing was to be
    /// reproduced.
    #[serde(skip)]
    pub reproduction: Option<Reproduction>,
    /// Optional build verification report.
    pub build_verification: Option<BuildVerificationReport>,
    /// Optional PR URL opened via server-mediated `open-pull-request`.
    pub pull_request_url: Option<String>,
    /// Changed files in workspace.
    pub changed_files: Vec<String>,
}

/// Past the run's deadline, the loop has this long to make its last call (Node's
/// `ANSWER_GRACE_MS`; the server serves it, without tools, as long): no model call waits past it.
pub(super) const ANSWER_GRACE: Duration = Duration::from_secs(5 * 60);
/// The least time a model call is given to answer: one asked for in the task's last moments still
/// gets its answer (`MIN_COMPLETION_TIMEOUT_MS`).
pub(super) const MIN_COMPLETION_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How often a wait before a model call is made again, or a command still running, tells the
/// server the run is still working: well inside the stale-run sweeper's 12 minutes, even when a
/// report is lost on the way (`AGENT_COMMAND_KEEP_ALIVE_INTERVAL_MS`).
pub const KEEP_RUN_ALIVE_INTERVAL: Duration = Duration::from_secs(2 * 60);

/// Whether a wait of `delay` from `now` would end too late for the call after it: at or past the
/// run's `deadline` and the grace its last answer has. A run with no deadline is never late.
pub(super) fn ends_too_late(now: Instant, delay: Duration, deadline: Option<Instant>) -> bool {
    deadline
        .and_then(|deadline| deadline.checked_add(ANSWER_GRACE))
        .is_some_and(|last| {
            now.checked_add(delay)
                .is_none_or(|retry_at| retry_at >= last)
        })
}

/// How the agent waits before a failed model call is made again: the clock's own time, or a
/// test's (Node's replaceable `CodeAgentCompletionRetry.sleep`).
#[derive(Clone)]
pub(super) struct RetryPause(Arc<dyn Fn(Duration) -> BoxedFuture<'static, ()> + Send + Sync>);

impl Default for RetryPause {
    fn default() -> Self {
        Self(Arc::new(|wait| Box::pin(tokio::time::sleep(wait))))
    }
}

impl fmt::Debug for RetryPause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RetryPause")
    }
}

/// Server-mediated `InHouseCodeAgent` (NEVER holds LLM provider keys).
#[derive(Debug)]
pub struct InHouseCodeAgent {
    pub(super) server: Arc<dyn CodeAgentServer>,
    pub(super) registry: TaskHandlerRegistry,
    pub(super) sandbox: RunnerSandboxDriver,
    pub(super) redactor: Arc<SecretRedactor>,
    pub(super) max_turns: usize,
    pub(super) max_context_chars: usize,
    pub(super) task_log: Option<CodeFixTaskLog>,
    pub(super) run: std::sync::Mutex<AgentRunState>,
    pub(super) retry_pause: RetryPause,
    pub(super) keep_alive_interval: Duration,
}

/// What one conversation keeps of its own size (Node's per-task `shrunkMaxChars` and
/// `cutResultOrigins`).
#[derive(Debug, Default)]
pub(super) struct ConversationFit {
    /// The size a context window error cut the conversation to: kept for the rest of it,
    /// whatever window the server says - it was wrong once.
    pub(super) shrunk_max_chars: Option<usize>,
    /// The results it holds cut to their start and end, as its last compaction left them.
    pub(super) cut_result_origins: HashMap<String, String>,
}

/// What the note for the rounds a compaction leaves out says of the task: the plan as it stands
/// and the files the model changed so far, in order.
pub(super) fn context_state(tools: &WorkspaceToolRuntime) -> ContextState {
    let mut changed_files: Vec<String> = tools.changed_files().iter().cloned().collect();
    changed_files.sort();
    ContextState {
        plan: (!tools.plan().is_empty()).then(|| render_plan(tools.plan())),
        changed_files,
    }
}

/// The run's limits as the server last said them, when its time is up, and the tool
/// calls it has made: one task's, across its first run and its repairs.
#[derive(Debug, Default)]
pub(super) struct AgentRunState {
    /// The model's context window in tokens, as the server last said it (none until it has, or
    /// when it cannot tell), and the size the conversation is kept under for it.
    pub(super) context_window_tokens: Option<u64>,
    pub(super) context_chars: Option<usize>,
    pub(super) limits: CodeAgentRunLimits,
    pub(super) started: Option<Instant>,
    pub(super) deadline: Option<Instant>,
    pub(super) tool_calls_made: u64,
}

struct SessionWindDownState<'a> {
    messages: &'a mut Vec<LlmMessage>,
    detector: &'a mut AgentLoopDetector,
    fit: &'a mut ConversationFit,
    turns: &'a mut usize,
    final_summary: &'a mut String,
}

/// What the model may call in a round.
#[derive(Clone, Copy)]
struct ToolRoundFlags<'a> {
    can_run_cmds: bool,
    allows_ask_question: bool,
    /// The production telemetry the run took, whose tools the server runs.
    production: Option<&'a ProductionTelemetry>,
    /// Every tool the model was offered.
    offered: &'a [LlmToolDefinition],
}

/// What one tool call came to.
struct ToolRun {
    output: String,
    is_error: bool,
    /// What the log says of it (`narration`); none of a call that was not made.
    narration: Option<String>,
}

/// One of the agent's sessions on a task.
struct Session<'a> {
    /// The task as its handler words it; none for the handler's own words.
    prompt: Option<&'a str>,
    /// Whether it repairs what the repository's commands said of the change. A repair looks at
    /// the change and at what failed, not at production.
    is_repair: bool,
    head_branch: &'a str,
    open_pr_when_changed: bool,
}

impl<'a> Session<'a> {
    /// A session on `prompt` that opens no pull request.
    fn on(prompt: &'a str, is_repair: bool) -> Self {
        Self {
            prompt: Some(prompt),
            is_repair,
            head_branch: "",
            open_pr_when_changed: false,
        }
    }
}

struct ToolRoundState<'a> {
    tools_rt: &'a mut WorkspaceToolRuntime,
    repro: &'a mut ReproductionStateMachine,
    messages: &'a mut Vec<LlmMessage>,
}

impl InHouseCodeAgent {
    /// Creates a new `InHouseCodeAgent`.
    pub fn new(
        server: Arc<dyn CodeAgentServer>,
        sandbox: RunnerSandboxDriver,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        Self {
            server,
            registry: TaskHandlerRegistry::new(),
            sandbox,
            redactor,
            // No cap on turns, as Node: the run's time limit and the limits the server
            // says with each answer end it.
            max_turns: usize::MAX,
            max_context_chars: DEFAULT_MAX_CONTEXT_CHARS,
            task_log: None,
            run: std::sync::Mutex::new(AgentRunState::default()),
            retry_pause: RetryPause::default(),
            keep_alive_interval: KEEP_RUN_ALIVE_INTERVAL,
        }
    }

    /// Waits with `pause` before a failed model call is made again, in place of the clock: a
    /// test's, which records the wait and does not make it.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_retry_pause<F, W>(mut self, pause: F) -> Self
    where
        F: Fn(Duration) -> W + Send + Sync + 'static,
        W: Future<Output = ()> + Send + 'static,
    {
        self.retry_pause = RetryPause(Arc::new(move |wait| Box::pin(pause(wait))));
        self
    }

    /// Tells the server the run is still working every `interval` while it waits or a command
    /// runs, in place of [`KEEP_RUN_ALIVE_INTERVAL`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_keep_alive_interval(mut self, interval: Duration) -> Self {
        self.keep_alive_interval = interval.max(Duration::from_millis(1));
        self
    }

    /// Writes each tool call, and each verification step, to the task's log.
    pub fn with_task_log(mut self, log: CodeFixTaskLog) -> Self {
        self.task_log = Some(log);
        self
    }

    /// Whether this agent runs commands: not where commands must be isolated and there
    /// is no sandbox to isolate them in.
    pub fn can_run_commands(&self) -> bool {
        self.sandbox.can_run_commands()
    }

    pub(super) fn run_state(&self) -> std::sync::MutexGuard<'_, AgentRunState> {
        self.run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps the limits a model's answer carried, and the run's deadline they give.
    pub(super) fn note_limits(&self, limits: Option<&Value>) {
        if let Some(limits) = limits.and_then(CodeAgentRunLimits::from_value) {
            self.keep_limits(limits);
        }
    }

    /// Keeps the limits an answer about production telemetry carried. It was no model call, so
    /// what the last one used stays as that one's answer said it.
    fn note_telemetry_limits(&self, limits: Option<&Value>) {
        if let Some(mut limits) = limits.and_then(CodeAgentRunLimits::from_value) {
            limits.last_call_tokens = self.run_state().limits.last_call_tokens;
            self.keep_limits(limits);
        }
    }

    fn keep_limits(&self, limits: CodeAgentRunLimits) {
        let mut run = self.run_state();
        let now = Instant::now();
        if let Some(left) = limits.time_left_ms {
            run.deadline = now.checked_add(Duration::from_millis(left));
        } else if let Some(minutes) = limits.time_limit_in_minutes.filter(|m| *m > 0) {
            let started = run.started.unwrap_or(now);
            run.deadline = started.checked_add(Duration::from_secs(minutes.saturating_mul(60)));
        }
        run.limits = limits;
    }

    /// Sizes the conversation to the model's context window, as the server said it with its
    /// latest answer (`applyContextWindow`): what the window holds, less the answer's room and
    /// what the tool definitions take ([`context_chars_for_window`]) - or the default when it
    /// cannot tell. Said in the run's log when the window is new.
    pub(super) fn apply_context_window(
        &self,
        context_window_tokens: Option<u64>,
        tool_definition_chars: usize,
    ) {
        let tokens = context_window_tokens.filter(|tokens| *tokens > 0);
        let mut run = self.run_state();
        let is_new = tokens.is_some() && tokens != run.context_window_tokens;
        run.context_window_tokens = tokens;
        run.context_chars =
            tokens.map(|tokens| context_chars_for_window(tokens, tool_definition_chars));
        let chars = run.context_chars.unwrap_or(self.max_context_chars);
        drop(run);
        if let (true, Some(tokens)) = (is_new, tokens) {
            self.log_info(&format!(
                "The model takes {} tokens in one request: the conversation is kept under {} characters.",
                with_thousands(tokens),
                with_thousands(u64::try_from(chars).unwrap_or(u64::MAX))
            ));
        }
    }

    /// The size the conversation is kept under: the model's window's, once the server has said
    /// it, else the default.
    pub(super) fn context_chars(&self) -> usize {
        self.run_state()
            .context_chars
            .unwrap_or(self.max_context_chars)
    }

    /// How many tokens a call asks the model to write (`getAnswerTokens`): fewer than the
    /// server's most only for a window too small to keep that much room for the answer, so the
    /// prompt fits beside it; none - the server's most - otherwise.
    pub(super) fn answer_tokens(&self) -> Option<u64> {
        self.run_state()
            .context_window_tokens
            .map(answer_tokens_for_window)
            .filter(|tokens| *tokens < MAX_ANSWER_TOKENS)
    }

    pub(super) fn log_info(&self, message: &str) {
        if let Some(log) = &self.task_log {
            log.info(message);
        }
    }

    /// The size the conversation is kept under: what the model's window holds, once the server
    /// has said it, else the default - and never more than a context window error cut it to.
    pub(super) fn context_size(&self, fit: &ConversationFit) -> ContextSize {
        let fitted = self.context_chars();
        ContextSize::new(
            fit.shrunk_max_chars
                .filter(|shrunk| *shrunk < fitted)
                .unwrap_or(fitted),
        )
    }

    /// Keeps the conversation inside the size this task keeps it under, or cuts it to that size
    /// now, with `force` (Node's `keepWithinContext`, `code_agent_context`): whether anything was
    /// cut. Getting back a result the model no longer has in any form is progress, so the loop
    /// detector forgets those results - and only those.
    pub(super) fn keep_within_context(
        &self,
        messages: &mut Vec<LlmMessage>,
        detector: &mut AgentLoopDetector,
        fit: &mut ConversationFit,
        state: &ContextState,
        force: bool,
    ) -> bool {
        let outcome = compact(
            std::mem::take(messages),
            self.context_size(fit),
            state,
            force,
            &fit.cut_result_origins,
        );
        if outcome.changed {
            self.log_info(&describe_compaction(&outcome));
            detector.forget_results(&outcome.forgotten_result_keys);
            fit.cut_result_origins = outcome.cut_result_origins;
        }
        *messages = outcome.messages;
        outcome.changed
    }

    /// One model call, made again when a repeat can help (Node's `requestCompletion`): the
    /// conversation it was made with may come back cut to fit.
    ///
    /// - A conversation too long for the model's context window, or larger than the server takes
    ///   in one request (HTTP 413), is cut to half the size and asked again at once - and the
    ///   smaller size kept for the rest of the conversation. When nothing more can be cut, the
    ///   call fails with the server's words.
    /// - A provider down, overloaded or slow, or a server that could not be reached, is waited
    ///   out (a minute, then five) with the run kept alive, never past the run's time; any other
    ///   failure a repeat could fix gets one more try; one no repeat gets past fails at once
    ///   (`code_agent_retry`).
    pub(super) async fn request_completion(
        &self,
        task_id: &str,
        messages: &mut Vec<LlmMessage>,
        tools: &[LlmToolDefinition],
        detector: &mut AgentLoopDetector,
        fit: &mut ConversationFit,
        state: &ContextState,
    ) -> Result<LlmCompletionResponse, CodeAgentError> {
        let mut attempt = 1u32;
        loop {
            let call = LlmCallOptions {
                max_tokens: self.answer_tokens(),
                timeout: Some(self.completion_timeout()),
            };
            let error = match self
                .server
                .llm_completion_within(task_id, messages, tools, call)
                .await
            {
                Ok(reply) => return Ok(reply),
                Err(error) => error,
            };
            let too_large = is_request_too_large(&error);
            if too_large || is_context_window_error(&error) {
                let size = self.context_size(fit);
                let Some(smaller) = shrink_context_size(size, measure_context_chars(messages))
                else {
                    return Err(error);
                };
                fit.shrunk_max_chars = Some(smaller.max_chars);
                if !self.keep_within_context(messages, detector, fit, state, true) {
                    return Err(error);
                }
                self.log_info(if too_large {
                    "The conversation was larger than the OneUptime server takes in one request; trying again with less of it."
                } else {
                    "The model said the conversation was too long for its context window; trying again with less of it."
                });
                continue;
            }
            let decision = decide(&error, attempt, rand::random::<f64>());
            let deadline = self.run_state().deadline;
            if !decision.should_retry || ends_too_late(Instant::now(), decision.delay, deadline) {
                return Err(error);
            }
            self.log_info(&format!(
                "The model call failed ({}). Trying again in {} seconds (attempt {} of {}).",
                describe_error(&error),
                (decision.delay.as_millis() as f64 / 1000.0).round(),
                attempt + 1,
                decision.max_attempts
            ));
            self.wait_keeping_run_alive(task_id, decision.delay).await;
            attempt += 1;
        }
    }

    /// How long a model call may take before it is given up: until the task's last call would be
    /// late (the run's deadline and the grace for the answer), never less than
    /// [`MIN_COMPLETION_TIMEOUT`] (`getCompletionTimeoutMs`).
    pub(super) fn completion_timeout(&self) -> Duration {
        self.run_state()
            .deadline
            .and_then(|deadline| deadline.checked_add(ANSWER_GRACE))
            .map_or(MIN_COMPLETION_TIMEOUT, |last| {
                last.saturating_duration_since(Instant::now())
                    .max(MIN_COMPLETION_TIMEOUT)
            })
    }

    /// Waits `delay` before a model call is made again, telling the server the run is still
    /// working meanwhile - at once, and every keep-alive interval - so the stale-run sweeper does
    /// not fail it (`waitKeepingRunAlive`).
    pub(super) async fn wait_keeping_run_alive(&self, task_id: &str, delay: Duration) {
        self.server.keep_run_alive(task_id).await;
        self.keeping_run_alive(task_id, (self.retry_pause.0)(delay))
            .await;
    }

    /// `work`, telling the server every keep-alive interval while it is not done that the run is
    /// still working (Node's `startAgentCommandKeepAlive`). The work goes on while the server
    /// answers, which can take a minute.
    pub(super) async fn keeping_run_alive<T>(
        &self,
        task_id: &str,
        work: impl Future<Output = T>,
    ) -> T {
        tokio::select! {
            done = work => done,
            never = self.telling_it_works(task_id) => match never {},
        }
    }

    /// Tells the server every keep-alive interval, without an end, that the run is still working.
    async fn telling_it_works(&self, task_id: &str) -> Infallible {
        let mut beats = tokio::time::interval_at(
            tokio::time::Instant::now() + self.keep_alive_interval,
            self.keep_alive_interval,
        );
        beats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            beats.tick().await;
            self.server.keep_run_alive(task_id).await;
        }
    }

    /// Runs the agent on `prompt` (the task as its handler words it, with everything the
    /// server sent about it) inside `copy`. Opens no pull request.
    pub fn run_with_prompt<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        copy: &'a WorkingCopy,
        prompt: &'a str,
    ) -> BoxedFuture<'a, Result<CodeAgentRunOutcome, CodeAgentError>> {
        Box::pin(self.run_session(ctx, copy, Session::on(prompt, false)))
    }

    /// Builds and tests the change in `copy` with the repository's setup, build
    /// and test commands, each for up to [`VERIFICATION_COMMAND_TIMEOUT`]; when one
    /// fails, asks the agent to repair its change (at most
    /// [`MAX_VERIFICATION_REPAIR_ATTEMPTS`] times) and runs them again (Node's
    /// `BuildVerification.verifyWithRepairs`).
    pub fn verify_with_repairs<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        copy: &'a WorkingCopy,
        original_prompt: &'a str,
    ) -> BoxedFuture<'a, VerificationOutcome> {
        Box::pin(self.verify_and_repair(ctx, copy, original_prompt))
    }

    pub(super) async fn verify_and_repair(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        original_prompt: &str,
    ) -> VerificationOutcome {
        if let Some(reason) = self
            .registry
            .get(ctx.task_type)
            .and_then(TaskHandlerSpec::verification_skipped)
        {
            self.log_info(reason);
            return VerificationOutcome::skipped(reason);
        }
        let commands = verification_commands(ctx);
        if !self.can_run_commands() {
            self.log_info(NO_COMMANDS_RUNNER_VERIFICATION_LOG);
            return VerificationOutcome::skipped(NO_COMMANDS_RUNNER_VERIFICATION_SUMMARY);
        }
        if commands.is_empty() {
            return VerificationOutcome::skipped(NO_COMMANDS_VERIFICATION_SUMMARY);
        }
        let described = commands
            .iter()
            .map(|(label, _)| *label)
            .collect::<Vec<_>>()
            .join(" → ");
        self.log_info(&format!(
            "Verifying the fix ({described}) at the repository root..."
        ));
        let mut failure = self
            .run_verification(&ctx.task_id, &commands, copy.path())
            .await;
        let mut attempts = 0usize;
        let mut repair_summaries = Vec::new();
        let mut repair_paths: Vec<String> = Vec::new();
        while let Some(failed) = failure.clone() {
            if attempts >= MAX_VERIFICATION_REPAIR_ATTEMPTS {
                break;
            }
            attempts += 1;
            self.log_info(&format!(
                "Verification failed on the {} command — asking the code agent to repair (attempt {attempts} of {MAX_VERIFICATION_REPAIR_ATTEMPTS})...",
                failed.stage
            ));
            let prompt = build_repair_prompt(original_prompt, &failed);
            // Listed after the commands ran and before the repair, so what they left behind
            // is not taken for the repair's.
            let before = self.list_dirty_paths(copy).await;
            let repaired = self
                .run_session(ctx, copy, Session::on(&prompt, true))
                .await;
            for path in self.list_dirty_paths(copy).await {
                if !before.contains(&path) && !repair_paths.contains(&path) {
                    repair_paths.push(path);
                }
            }
            match repaired {
                Ok(outcome) => {
                    if !outcome.summary.trim().is_empty() {
                        repair_summaries.push(outcome.summary);
                    }
                }
                Err(err) => {
                    self.log_info(&format!(
                        "Repair attempt {attempts} did not complete: {}",
                        self.redactor.redact(&err.to_string(), &[])
                    ));
                    break;
                }
            }
            failure = self
                .run_verification(&ctx.task_id, &commands, copy.path())
                .await;
        }
        let attempt_word = |count: usize| if count == 1 { "attempt" } else { "attempts" };
        match failure {
            None => {
                let repaired = if attempts > 0 {
                    format!(
                        " (after {attempts} automatic repair {})",
                        attempt_word(attempts)
                    )
                } else {
                    String::new()
                };
                self.log_info(&format!("Verification passed ({described})."));
                VerificationOutcome {
                    status: FixVerificationStatus::Passed,
                    summary: format!("Verified on the Runner before this pull request opened: {described} all passed at the repository root{repaired}."),
                    repair_attempts_used: attempts,
                    repair_summaries,
                    repair_paths,
                    failed_stage: None,
                    failed_command: None,
                    output_tail: None,
                }
            }
            Some(failed) => {
                self.log_info(&format!(
                    "Verification still failing after {attempts} repair attempt(s); the change is labeled as failed."
                ));
                VerificationOutcome {
                    status: FixVerificationStatus::Failed,
                    summary: format!(
                        "Verification FAILED: the {} command (`{}`) still failed after {attempts} repair {}. The pull request was opened anyway so the work is not lost — review the failure before merging.",
                        failed.stage,
                        truncate_for_summary(&failed.command),
                        attempt_word(attempts)
                    ),
                    repair_attempts_used: attempts,
                    repair_summaries,
                    repair_paths,
                    failed_stage: Some(failed.stage),
                    failed_command: Some(failed.command),
                    output_tail: Some(failed.output_tail),
                }
            }
        }
    }

    /// Every changed or new path of `copy`, as git lists them.
    pub(super) async fn list_dirty_paths(&self, copy: &WorkingCopy) -> Vec<String> {
        git_changed_files(copy, &self.redactor)
            .await
            .unwrap_or_default()
    }

    /// Runs `commands` in order; the first that does not pass, or none. A repository's tests can
    /// be silent for longer than the server waits for a word of the run, so it is kept alive.
    pub(super) async fn run_verification(
        &self,
        task_id: &str,
        commands: &[(&'static str, String)],
        workspace_dir: &Path,
    ) -> Option<VerificationFailure> {
        let environment = runner_environment();
        for (label, command) in commands {
            let failed = |tail: String| VerificationFailure {
                stage: (*label).to_string(),
                command: command.clone(),
                output_tail: tail,
            };
            let run = self.sandbox.execute_stage(
                label,
                workspace_dir,
                command,
                &environment,
                VERIFICATION_COMMAND_TIMEOUT,
                &self.redactor,
            );
            match self.keeping_run_alive(task_id, run).await {
                Err(err) => {
                    return Some(failed(format!(
                        "The {label} command was not run: {}",
                        self.redactor.redact(&err.to_string(), &[])
                    )))
                }
                Ok(result) if result.timed_out => {
                    return Some(failed(format!(
                        "{}\n\n(The {label} command was killed after exceeding the {}s verification timeout.)",
                        last_chars(&result.output, VERIFICATION_OUTPUT_TAIL_CHARS),
                        VERIFICATION_COMMAND_TIMEOUT.as_secs()
                    )))
                }
                Ok(result) if result.exit_code != Some(0) => {
                    let code = result
                        .exit_code
                        .map_or_else(|| "no exit code".to_string(), |code| code.to_string());
                    return Some(failed(format!(
                        "{}\n\n(The {label} command exited with code {code}.)",
                        last_chars(&result.output, VERIFICATION_OUTPUT_TAIL_CHARS)
                    )));
                }
                Ok(_) => {}
            }
        }
        None
    }

    /// Caps the turns of each run (none unless set), and sets the context compaction
    /// threshold.
    pub fn with_limits(mut self, max_turns: usize, max_context_chars: usize) -> Self {
        self.max_turns = max_turns;
        self.max_context_chars = max_context_chars;
        self
    }

    /// Runs a full server-mediated code-fix session inside `copy`.
    pub fn run<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        copy: &'a WorkingCopy,
        head_branch: &'a str,
        open_pr_when_changed: bool,
    ) -> BoxedFuture<'a, Result<CodeAgentRunOutcome, CodeAgentError>> {
        Box::pin(self.run_session(
            ctx,
            copy,
            Session {
                prompt: None,
                is_repair: false,
                head_branch,
                open_pr_when_changed,
            },
        ))
    }

    fn evaluate_session_turn_limits(
        &self,
        stopped_by_loop: bool,
    ) -> (Option<RunStop>, CodeAgentRunLimits, u64, Option<Instant>) {
        let run = self.run_state();
        let now = Instant::now();
        let stop = if stopped_by_loop {
            Some(RunStop {
                reason: RunStopReason::Loop,
                may_answer: true,
            })
        } else if run.deadline.is_some_and(|deadline| now >= deadline) {
            Some(RunStop {
                reason: RunStopReason::TimeLimit,
                may_answer: true,
            })
        } else {
            run.limits.cap_stop(run.tool_calls_made)
        };
        let left = run
            .deadline
            .map(|deadline| deadline.saturating_duration_since(now));
        (
            stop,
            run.limits.clone(),
            command_max_seconds(run.limits.command_time_limit_in_minutes, left),
            run.deadline,
        )
    }

    async fn wind_down_stopped_session(
        &self,
        task_id: &str,
        stop: RunStop,
        limits: &CodeAgentRunLimits,
        tools_rt: &WorkspaceToolRuntime,
        session: SessionWindDownState<'_>,
    ) -> Result<(), CodeAgentError> {
        let SessionWindDownState {
            messages,
            detector,
            fit,
            turns,
            final_summary,
        } = session;
        if stop.may_answer {
            messages.push(LlmMessage {
                role: "user".to_string(),
                content: limits.wind_down_instruction(stop.reason),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
            // A long task stays inside the model's context window, its last call too.
            let state = context_state(tools_rt);
            self.keep_within_context(messages, detector, fit, &state, false);
            let reply = self
                .request_completion(task_id, messages, &[], detector, fit, &state)
                .await?;
            self.note_limits(reply.limits.as_ref());
            self.apply_context_window(reply.context_window_tokens, 0);
            *final_summary = self.redactor.redact(&reply.content, &[]);
            *turns += 1;
        }
        let note = limits.stop_note(stop.reason);
        self.log_info(&note);
        *final_summary = if final_summary.trim().is_empty() {
            note
        } else {
            format!("{}\n\n{note}", final_summary.trim_end())
        };
        Ok(())
    }

    /// What production telemetry the run may read, asked of the server when the task looks for
    /// something in production. The run goes on without it when the server offers none or cannot
    /// be asked, and its log says why.
    async fn load_production_telemetry(
        &self,
        task_id: &str,
        question: Option<ProductionQuestion>,
    ) -> Option<ProductionTelemetry> {
        question?;
        let offer = match self.server.telemetry_tools(task_id).await {
            Ok(offer) => offer,
            Err(error) => {
                self.log_info(&format!(
                    "Production telemetry is not available to this run: {}",
                    self.redactor.redact(&error.to_string(), &[])
                ));
                return None;
            }
        };
        let limits = offer.limits.clone();
        match ProductionTelemetry::take(offer) {
            Ok(telemetry) => {
                self.note_telemetry_limits(limits.as_ref());
                self.log_info(&telemetry.describe());
                Some(telemetry)
            }
            Err(reason) => {
                self.log_info(&reason);
                None
            }
        }
    }

    /// One production telemetry call, which the server runs. A refusal reaches the model in the
    /// server's words, for it to act on.
    async fn query_production(&self, task_id: &str, call: &LlmToolCall) -> ToolRun {
        match self
            .server
            .run_telemetry_tool(task_id, &call.name, call.arguments.clone())
            .await
        {
            Ok(answer) => {
                self.note_telemetry_limits(answer.limits.as_ref());
                ToolRun {
                    output: self.redactor.redact(&answer.output, &[]),
                    is_error: false,
                    narration: Some(format!(
                        "queried production with {}: {}",
                        call.name, answer.citation_label
                    )),
                }
            }
            Err(error) => ToolRun {
                output: self.redactor.redact(&format!("Error: {error}"), &[]),
                is_error: true,
                narration: Some(narration::telemetry_failed(
                    &self.redactor,
                    &call.name,
                    &error,
                )),
            },
        }
    }

    /// What a call past the run's time or its tool calls is answered with, not made (as Node).
    fn tool_call_refusal(&self) -> Option<String> {
        let run = self.run_state();
        if run
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            Some(run.limits.skipped_tool_call_text(RunStopReason::TimeLimit))
        } else if run
            .limits
            .max_tool_calls
            .is_some_and(|max| run.tool_calls_made >= max)
        {
            Some(run.limits.skipped_tool_call_text(RunStopReason::ToolCalls))
        } else {
            None
        }
    }

    /// Logs that a test failed on the base code, or passes with the fix, when it did not
    /// `before`.
    fn log_reproduction_phase(
        &self,
        before: ReproductionPhaseState,
        repro: &ReproductionStateMachine,
    ) {
        let now = repro.phase();
        let test = repro.test_file().unwrap_or("reproduction test");
        match now {
            _ if now == before => {}
            ReproductionPhaseState::RedConfirmed if before == ReproductionPhaseState::Initial => {
                self.log_info(&format!("Reproduction phase confirmed Red with {test}."));
            }
            ReproductionPhaseState::GreenConfirmed => {
                self.log_info(&format!("Reproduction phase confirmed Green with {test}."));
            }
            _ => {}
        }
    }

    /// Runs one tool call: here, in the workspace, or - a production telemetry tool the run was
    /// offered - on the server. No other name is a tool.
    async fn run_tool_call(
        &self,
        task_id: &str,
        call: &LlmToolCall,
        flags: ToolRoundFlags<'_>,
        tools_rt: &mut WorkspaceToolRuntime,
        repro: &mut ReproductionStateMachine,
    ) -> ToolRun {
        let error = |narration: String, output: String| ToolRun {
            output,
            is_error: true,
            narration: Some(narration),
        };
        if call.name == "run_command" && !flags.can_run_cmds {
            let refused = narration::refused_on_global_runner(&self.redactor, &call.arguments);
            return error(refused, "run_command is not available on this Runner. Make the change with the file tools (read_file, edit_file, write_file, search_files and the others); the repository's own CI and the reviewer build and test it after the pull request opens.".to_string());
        }
        if WORKSPACE_TOOL_NAMES.contains(&call.name.as_str()) {
            let before = repro.phase();
            let work = tools_rt.execute_tool(
                &call.name,
                &call.arguments,
                flags.allows_ask_question,
                repro,
            );
            // A command may run for long: the run is kept alive while it does.
            let (output, is_error) = if call.name == "run_command" {
                self.keeping_run_alive(task_id, work).await
            } else {
                work.await
            };
            self.log_reproduction_phase(before, repro);
            return ToolRun {
                output,
                is_error,
                narration: Some(tools_rt.narration().to_string()),
            };
        }
        if flags
            .production
            .is_some_and(|telemetry| telemetry.has_tool(&call.name))
        {
            return self.query_production(task_id, call).await;
        }
        let names: Vec<&str> = flags
            .offered
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        error(
            narration::unknown_tool(&self.redactor, &call.name),
            format!(
                "Error: unknown tool {:?}. The tools you have are: {}.",
                call.name,
                names.join(", ")
            ),
        )
    }

    async fn execute_session_tool_calls(
        &self,
        task_id: &str,
        tool_calls: &[LlmToolCall],
        flags: ToolRoundFlags<'_>,
        state: &mut ToolRoundState<'_>,
    ) -> Vec<AgentLoopToolCall> {
        let ToolRoundState {
            tools_rt,
            repro,
            messages,
        } = state;
        let mut round_calls = Vec::new();
        for tc in tool_calls {
            let ran = match self.tool_call_refusal() {
                Some(output) => ToolRun {
                    output,
                    is_error: true,
                    narration: None,
                },
                None => {
                    self.run_state().tool_calls_made += 1;
                    self.run_tool_call(task_id, tc, flags, tools_rt, repro)
                        .await
                }
            };

            // As Node: a call that a limit of the run stopped was not made, so it is no step.
            if let (Some(log), Some(narration)) = (&self.task_log, &ran.narration) {
                log.tool_call(&tc.name, narration, &tc.arguments, &ran.output);
            }

            messages.push(LlmMessage {
                role: "tool".to_string(),
                content: ran.output.clone(),
                tool_calls: Vec::new(),
                tool_call_id: Some(tc.id.clone()),
            });

            round_calls.push(AgentLoopToolCall {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
                output: ran.output,
                is_error: ran.is_error,
            });
        }
        round_calls
    }

    /// Starts the run's clock, once for all its sessions.
    fn start_clock(&self) {
        let mut run = self.run_state();
        if run.started.is_none() {
            let now = Instant::now();
            run.started = Some(now);
            run.deadline = now.checked_add(Duration::from_secs(
                run.limits.time_limit_minutes().saturating_mul(60),
            ));
        }
    }

    async fn run_session(
        &self,
        ctx: &CodeFixTaskContext,
        copy: &WorkingCopy,
        session: Session<'_>,
    ) -> Result<CodeAgentRunOutcome, CodeAgentError> {
        // The registry has a handler for every task type.
        let handler = self
            .registry
            .get(ctx.task_type)
            .ok_or(CodeAgentError::UnknownTaskType(format!(
                "{:?}",
                ctx.task_type
            )))?;

        let mut tools_rt =
            WorkspaceToolRuntime::new(copy.clone(), self.sandbox.clone(), self.redactor.clone())?;
        let instructions = read_repository_instructions(&tools_rt.guard);
        let profile = repository_profile(copy, &tools_rt.guard).await;
        let mut detector = AgentLoopDetector::new();
        let mut fit = ConversationFit::default();

        let can_run_cmds = self.can_run_commands();
        // A repair's session is not followed: the test is run again after it.
        let mut repro = ReproductionStateMachine::new(
            handler.supports_reproduction && can_run_cmds && !session.is_repair,
        );

        self.start_clock();
        let production = self
            .load_production_telemetry(
                &ctx.task_id,
                handler.production_question.filter(|_| !session.is_repair),
            )
            .await;

        // As Node: the system prompt holds the task, the repository's own instructions
        // and how to work with the tools; one user message starts the run.
        let task_prompt = session
            .prompt
            .map_or_else(|| handler.build_prompt(ctx), ToOwned::to_owned);
        let system_prompt = build_system_prompt(&SystemPromptOptions {
            task_prompt: &task_prompt,
            instructions: instructions.as_ref(),
            profile: profile.as_deref(),
            checks_change: !handler.posts_github_review && handler.verification_skipped().is_none(),
            can_run_commands: can_run_cmds,
            production: production.as_ref(),
            allow_questions: handler.allows_ask_question,
        });
        let message = |role: &str, content: String| LlmMessage {
            role: role.to_string(),
            content,
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        let mut messages = vec![
            message("system", system_prompt),
            message("user", CODE_AGENT_BEGIN.to_string()),
        ];

        let mut turns = 0usize;
        let mut final_summary = String::new();
        let mut stopped_by_loop = false;
        let mut asked_question = None;

        while turns < self.max_turns {
            // The run's limits as the server last said them: past one, the model is asked
            // for a last answer without tools (when it may still answer) and the run ends.
            let (stop, limits, max_seconds, deadline) =
                self.evaluate_session_turn_limits(stopped_by_loop);
            if let Some(stop) = stop {
                self.wind_down_stopped_session(
                    &ctx.task_id,
                    stop,
                    &limits,
                    &tools_rt,
                    SessionWindDownState {
                        messages: &mut messages,
                        detector: &mut detector,
                        fit: &mut fit,
                        turns: &mut turns,
                        final_summary: &mut final_summary,
                    },
                )
                .await?;
                break;
            }
            turns += 1;
            tools_rt.set_command_limits(max_seconds, deadline);
            let tool_defs = code_agent_tool_definitions(
                can_run_cmds.then_some(max_seconds),
                production.as_ref(),
                handler.allows_ask_question,
            );
            // A long task stays inside the model's context window: the plan and the files changed
            // go into the note for the rounds left out.
            let state = context_state(&tools_rt);
            self.keep_within_context(&mut messages, &mut detector, &mut fit, &state, false);

            let reply = self
                .request_completion(
                    &ctx.task_id,
                    &mut messages,
                    &tool_defs,
                    &mut detector,
                    &mut fit,
                    &state,
                )
                .await?;
            self.note_limits(reply.limits.as_ref());
            // What the tool definitions take of a request, in characters.
            let tool_definition_chars =
                serde_json::to_string(&tool_defs).map_or(0, |json| json.len());
            self.apply_context_window(reply.context_window_tokens, tool_definition_chars);
            final_summary = self.redactor.redact(&reply.content, &[]);

            messages.push(LlmMessage {
                role: "assistant".to_string(),
                content: reply.content.clone(),
                tool_calls: reply.tool_calls.clone(),
                tool_call_id: None,
            });

            if reply.tool_calls.is_empty() {
                break;
            }

            // As Node: a question for the person ends the turn - they answer in the task's
            // conversation, and that answer starts the next one. Any other tool the model
            // asked for alongside it is not run.
            if let Some(question) = handler
                .allows_ask_question
                .then(|| read_question(&reply.tool_calls))
                .flatten()
            {
                let question = self.redactor.redact(&question, &[]);
                if let Some(log) = &self.task_log {
                    log.tool_call(
                        ASK_QUESTION_TOOL_NAME,
                        &narration::asked(&self.redactor, &question),
                        &json!({ "question": question }),
                        "",
                    );
                }
                final_summary = [final_summary.trim(), question.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                asked_question = Some(question);
                break;
            }

            let round_calls = self
                .execute_session_tool_calls(
                    &ctx.task_id,
                    &reply.tool_calls,
                    ToolRoundFlags {
                        can_run_cmds,
                        allows_ask_question: handler.allows_ask_question,
                        production: production.as_ref(),
                        offered: &tool_defs,
                    },
                    &mut ToolRoundState {
                        tools_rt: &mut tools_rt,
                        repro: &mut repro,
                        messages: &mut messages,
                    },
                )
                .await;

            match detector.record_round(&round_calls) {
                AgentLoopVerdict::Continue => {}
                AgentLoopVerdict::Nudge => {
                    messages.push(LlmMessage {
                        role: "user".to_string(),
                        content: detector.nudge_instruction(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
                AgentLoopVerdict::Stop => {
                    // The next call is its last: what it found, without tools.
                    self.log_info(&format!(
                        "Stopping early: {}",
                        detector.stop_reason().unwrap_or("the run repeats itself")
                    ));
                    stopped_by_loop = true;
                }
            }
        }

        let reproduction = repro.finish(&tools_rt.guard, &final_summary);
        if let Some(Reproduction { evidence, .. }) = &reproduction {
            let reason = evidence
                .reason
                .as_deref()
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            self.log_info(&format!(
                "Reproduction verification: {}{reason}",
                evidence.status.as_str()
            ));
        }

        // The change is built and tested before it is pushed, by the caller
        // (`verify_with_repairs`), whose result decides what the pull request says.
        let build_verification = None;

        let (changed_files, left_out) = tools_rt.modified_files().await;
        if left_out > 0 {
            self.log_info(&format!(
                "Excluded {left_out} path(s) produced by run_command (build output, caches) from the change set."
            ));
        }

        let pull_request_url = if session.open_pr_when_changed
            && !changed_files.is_empty()
            && !handler.posts_github_review
            && asked_question.is_none()
        {
            let pr_meta = handler.build_pr_metadata(ctx, &final_summary);
            let url = self
                .server
                .open_pull_request(&OpenPullRequestRequest {
                    task_id: ctx.task_id.clone(),
                    code_repository_id: ctx.code_repository_id.clone(),
                    head_branch: session.head_branch.to_string(),
                    base_branch: ctx.base_branch.clone(),
                    title: pr_meta.title,
                    body: pr_meta.body,
                    ..OpenPullRequestRequest::default()
                })
                .await?;
            Some(url)
        } else {
            None
        };

        Ok(CodeAgentRunOutcome {
            summary: final_summary,
            turns,
            stopped_by_loop_detector: stopped_by_loop,
            loop_stop_reason: detector.stop_reason().map(ToOwned::to_owned),
            asked_question,
            reproduction,
            build_verification,
            pull_request_url,
            changed_files,
        })
    }
}
