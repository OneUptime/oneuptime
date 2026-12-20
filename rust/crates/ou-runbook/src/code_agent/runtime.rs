//! Server-mediated `InHouseCodeAgent` and `WorkspaceToolRuntime`.

use super::*;
use crate::code_agent_context::{
    compact, describe as describe_compaction, measure_context_chars, shrink_context_size,
    ContextSize, ContextState,
};
use crate::code_agent_retry::{
    decide, describe_error, is_context_window_error, is_request_too_large,
};
use crate::code_agent_tools::{
    apply_edits, build_system_prompt, code_agent_tool_definitions, command_max_seconds,
    default_command_timeout_seconds, describe_command_timed_out, describe_edit, parse_plan,
    read_file_window, read_repository_instructions, render_plan, requested_command_timeout_seconds,
    shorten_tool_output, CodeAgentRunLimits, PlanStep, RunStop, RunStopReason, SystemPromptOptions,
    CODE_AGENT_BEGIN,
};
use crate::code_fix_git::git_changed_files;
use crate::code_fix_log::CodeFixTaskLog;
use crate::governance::SecretRedactor;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::process::Command;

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmToolDefinition {
    /// Tool name.
    pub name: String,
    /// Short description.
    pub description: String,
    /// JSON Schema parameters.
    pub parameters: Value,
}

/// Response from server-mediated `/api/ai-agent-data/llm-completion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    /// Executes a server-side read-only production telemetry tool.
    async fn run_telemetry_tool(
        &self,
        task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<String, CodeAgentError>;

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

    async fn run_telemetry_tool(
        &self,
        task_id: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<String, CodeAgentError> {
        let v =
            CodeFixBackendClient::run_telemetry_tool(self, task_id, tool_name, arguments).await?;
        Ok(v.to_string())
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

/// Runs the model's tool calls inside the workspace, behind `CodeAgentWorkspaceGuard` and
/// `RunnerSandboxDriver`, taking the arguments Node's tools take (`code_agent_tools`).
#[derive(Debug)]
pub struct WorkspaceToolRuntime {
    pub(super) guard: CodeAgentWorkspaceGuard,
    pub(super) sandbox: RunnerSandboxDriver,
    pub(super) redactor: Arc<SecretRedactor>,
    pub(super) saved_outputs: HashMap<String, String>,
    pub(super) plan: Vec<PlanStep>,
    pub(super) asked_question: Option<String>,
    pub(super) changed_files: HashSet<String>,
    pub(super) command_artifacts: HashSet<String>,
    pub(super) read_files: HashSet<String>,
    pub(super) command_max_seconds: u64,
    pub(super) run_deadline: Option<Instant>,
}

impl WorkspaceToolRuntime {
    /// Creates a new workspace tool runtime.
    pub fn new(
        guard: CodeAgentWorkspaceGuard,
        sandbox: RunnerSandboxDriver,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        Self {
            guard,
            sandbox,
            redactor,
            saved_outputs: HashMap::new(),
            plan: Vec::new(),
            asked_question: None,
            changed_files: HashSet::new(),
            command_artifacts: HashSet::new(),
            read_files: HashSet::new(),
            command_max_seconds: command_max_seconds(None, None),
            run_deadline: None,
        }
    }

    /// The longest a command the model runs may take: the project's Time Limit per
    /// Command, 10 minutes unless set here. A command gets 120 seconds of it, or less,
    /// unless it asks for longer (`timeout_seconds`).
    pub fn with_command_timeout(mut self, timeout: Duration) -> Self {
        self.command_max_seconds = timeout.as_secs().max(1);
        self
    }

    /// Sets the longest a command may run, and when the run's time is up (a command never
    /// runs past it).
    pub fn set_command_limits(&mut self, max_seconds: u64, run_deadline: Option<Instant>) {
        self.command_max_seconds = max_seconds.max(1);
        self.run_deadline = run_deadline;
    }

    /// Returns any question posed via `ask_question`.
    pub fn asked_question(&self) -> Option<&str> {
        self.asked_question.as_deref()
    }

    /// The plan the model keeps with `update_plan`.
    pub fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    /// Returns workspace-relative paths modified by file write/edit/delete/move tools.
    pub fn changed_files(&self) -> &HashSet<String> {
        &self.changed_files
    }

    /// Every changed or new path of the workspace, as git lists them; none where it is no
    /// git repository.
    pub(super) async fn dirty_paths(&self) -> Option<Vec<String>> {
        match git_changed_files(self.guard.root(), &self.redactor).await {
            Ok(paths) => Some(paths),
            Err(error) => {
                tracing::debug!("Could not list the workspace's changes: {error}");
                None
            }
        }
    }

    /// The files this run changed (Node's `getModifiedFiles`), and how many more a command
    /// produced: everything dirty in the tree, less what a command left behind that the
    /// model never wrote itself - an install's output and build artifacts, which are no part
    /// of the change. Anything the model changed with the file tools is kept, even if a
    /// command touched it afterwards. Where the workspace is no git repository, what the file
    /// tools changed.
    pub async fn modified_files(&self) -> (Vec<String>, usize) {
        let Some(dirty) = self.dirty_paths().await else {
            let mut written: Vec<String> = self.changed_files.iter().cloned().collect();
            written.sort();
            return (written, 0);
        };
        let (mut modified, artifacts): (Vec<String>, Vec<String>) =
            dirty.into_iter().partition(|path| {
                self.changed_files.contains(path) || !self.command_artifacts.contains(path)
            });
        modified.sort();
        (modified, artifacts.len())
    }

    /// Executes one workspace tool call and returns `(output, is_error)`.
    pub fn execute_tool<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        allows_ask_question: bool,
        repro: &'a mut ReproductionStateMachine,
    ) -> BoxedFuture<'a, (String, bool)> {
        Box::pin(self.run_tool(name, args, allows_ask_question, repro))
    }

    pub(super) async fn run_tool(
        &mut self,
        name: &str,
        args: &Value,
        allows_ask_question: bool,
        repro: &mut ReproductionStateMachine,
    ) -> (String, bool) {
        let res = match name {
            "read_file" => self.tool_read_file(args),
            "write_file" => self.tool_write_file(args, repro),
            "edit_file" => self.tool_edit_file(args, repro),
            "delete_file" => self.tool_delete_file(args, repro),
            "move_file" => self.tool_move_file(args, repro),
            "list_directory" => crate::code_agent_tools::list_directory(&self.guard, args),
            "find_files" => crate::code_agent_tools::find_files(&self.guard, args),
            "search_files" => crate::code_agent_tools::search_files(&self.guard, args),
            "git" => self.tool_git(args).await,
            "read_tool_output" => {
                crate::code_agent_tools::read_tool_output(&self.saved_outputs, args)
            }
            "update_plan" => self.tool_update_plan(args),
            "ask_question" => {
                if !allows_ask_question {
                    Err(CodeAgentError::WorkspaceRefused(
                        "ask_question is not enabled for this task type".to_string(),
                    ))
                } else {
                    self.tool_ask_question(args)
                }
            }
            "run_command" => self.tool_run_command(args, repro).await,
            other => Err(CodeAgentError::WorkspaceRefused(format!(
                "unknown workspace tool `{other}`"
            ))),
        };

        match res {
            Ok(raw) => {
                let redacted = self.redactor.redact(&raw, &[]);
                // As Node: a long output shows its start and its end; the whole of it is
                // kept for read_tool_output.
                let id = format!("out-{}", self.saved_outputs.len() + 1);
                match shorten_tool_output(&id, &redacted) {
                    Some(shown) => {
                        self.saved_outputs.insert(id, redacted);
                        (shown, false)
                    }
                    None => (redacted, false),
                }
            }
            Err(err) => (self.redactor.redact(&err.to_string(), &[]), true),
        }
    }

    pub(super) fn tool_read_file(&mut self, args: &Value) -> Result<String, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_for_read(path)?;
        let bytes = fs::read(&target.absolute_path).map_err(io_error)?;
        if bytes.iter().take(8_000).any(|byte| *byte == 0) {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "{path} is not a text file."
            )));
        }
        let rel = target.relative_path.to_string_lossy().into_owned();
        let window = read_file_window(&rel, &String::from_utf8_lossy(&bytes), args)?;
        self.read_files.insert(rel);
        Ok(window)
    }

    pub(super) fn tool_write_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<String, CodeAgentError> {
        let path = req_str(args, "path")?;
        let content = req_str(args, "content")?;
        if content.chars().count() > MAX_WRITE_FILE_CHARS {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "write_file exceeds max length of {MAX_WRITE_FILE_CHARS} chars"
            )));
        }
        let target = self.guard.resolve_for_write(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        if target.absolute_path.is_file()
            && !self.read_files.contains(&rel)
            && !self.changed_files.contains(&rel)
        {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "{rel} already exists, and you have not read it in this task. write_file replaces a whole file: read it first with read_file, and change it with edit_file, which replaces only the text you name."
            )));
        }
        // A file written is never the root, so it has a parent.
        fs::create_dir_all(target.absolute_path.parent().unwrap_or(self.guard.root()))
            .map_err(io_error)?;
        fs::write(&target.absolute_path, content).map_err(io_error)?;
        self.changed_files.insert(rel.clone());
        self.read_files.insert(rel.clone());
        repro.record_source_edit();
        Ok(format!("wrote {rel} ({} bytes)", content.len()))
    }

    pub(super) fn tool_edit_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<String, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_for_write(path)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        let existing = match fs::read_to_string(&target.absolute_path) {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(CodeAgentError::WorkspaceRefused(format!(
                    "{rel} does not exist; create it with write_file."
                )))
            }
            Err(error) => return Err(io_error(error)),
        };
        let updated = apply_edits(&rel, &existing, args)?;
        fs::write(&target.absolute_path, &updated).map_err(io_error)?;
        self.changed_files.insert(rel.clone());
        self.read_files.insert(rel.clone());
        repro.record_source_edit();
        Ok(describe_edit(&rel, &existing, &updated))
    }

    pub(super) fn tool_delete_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<String, CodeAgentError> {
        let path = req_str(args, "path")?;
        let target = self.guard.resolve_entry(path)?;
        fs::remove_file(&target.absolute_path).map_err(io_error)?;
        let rel = target.relative_path.to_string_lossy().into_owned();
        self.changed_files.insert(rel.clone());
        repro.record_source_edit();
        Ok(format!("deleted {rel}"))
    }

    pub(super) fn tool_move_file(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<String, CodeAgentError> {
        let from = req_str(args, "from")?;
        let to = req_str(args, "to")?;
        let src = self.guard.resolve_entry(from)?;
        let dst = self.guard.resolve_entry(to)?;
        let dst_rel = dst.relative_path.to_string_lossy().into_owned();
        if fs::symlink_metadata(&dst.absolute_path).is_ok() {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "{dst_rel} already exists. Delete it first, or move the file somewhere else."
            )));
        }
        // An entry moved to is never the root, so it has a parent.
        fs::create_dir_all(dst.absolute_path.parent().unwrap_or(self.guard.root()))
            .map_err(io_error)?;
        fs::rename(&src.absolute_path, &dst.absolute_path).map_err(io_error)?;
        self.changed_files
            .insert(src.relative_path.to_string_lossy().into_owned());
        self.changed_files.insert(dst_rel.clone());
        repro.record_source_edit();
        Ok(format!(
            "moved {} -> {dst_rel}",
            src.relative_path.to_string_lossy()
        ))
    }

    pub(super) async fn tool_git(&self, args: &Value) -> Result<String, CodeAgentError> {
        let (command, untracked) = crate::code_agent_tools::git_command(args)?;
        let timeout =
            Duration::from_secs(default_command_timeout_seconds(self.command_max_seconds));
        let mut cmd = Command::new("git");
        cmd.args(&command).current_dir(self.guard.root());
        let res = run_command_with_timeout(cmd, timeout, &self.redactor, None).await?;
        if res.timed_out {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "git was stopped after {}.",
                describe_command_timeout(timeout)
            )));
        }
        if res.exit_code != Some(0) {
            return Err(CodeAgentError::WorkspaceRefused(format!(
                "git failed: {}",
                res.output.trim()
            )));
        }
        let mut out = res.output.trim_end().to_string();
        if let Some(list) = untracked {
            let mut cmd = Command::new("git");
            cmd.args(&list).current_dir(self.guard.root());
            let listed = run_command_with_timeout(cmd, timeout, &self.redactor, None).await?;
            let new_files = listed.output.trim();
            if listed.exit_code == Some(0) && !new_files.is_empty() {
                out.push_str(&format!(
                    "\n\nNew files (git diff does not show them; read them with read_file):\n{new_files}"
                ));
            }
        }
        if out.trim().is_empty() {
            out = "(git showed nothing.)".to_string();
        }
        Ok(out)
    }

    pub(super) fn tool_update_plan(&mut self, args: &Value) -> Result<String, CodeAgentError> {
        self.plan = parse_plan(args)?;
        Ok(format!("Plan updated:\n{}", render_plan(&self.plan)))
    }

    pub(super) fn tool_ask_question(&mut self, args: &Value) -> Result<String, CodeAgentError> {
        let q = req_str(args, "question")?;
        let trimmed: String = q.trim().chars().take(4_000).collect();
        if trimmed.is_empty() {
            return Err(CodeAgentError::WorkspaceRefused(
                "question must not be empty".to_string(),
            ));
        }
        self.asked_question = Some(trimmed.clone());
        Ok(format!("question recorded: {trimmed}"))
    }

    pub(super) async fn tool_run_command(
        &mut self,
        args: &Value,
        repro: &mut ReproductionStateMachine,
    ) -> Result<String, CodeAgentError> {
        let command = req_str(args, "command")?;
        CodeAgentWorkspaceGuard::check_shell_command(command)?;

        // As Node: 120 seconds unless `timeout_seconds` asks for longer, up to the
        // project's Time Limit per Command, and never past the run's own time.
        let max_seconds = self.command_max_seconds;
        let mut timeout = Duration::from_secs(requested_command_timeout_seconds(
            args.get("timeout_seconds"),
            max_seconds,
        ));
        let mut held_to_time_left = false;
        if let Some(deadline) = self.run_deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left < timeout {
                timeout = left.max(Duration::from_secs(1));
                held_to_time_left = true;
            }
        }

        // What this command creates is the command's, not the agent's, so build output is
        // not taken for part of the change.
        let dirty_before: HashSet<String> = self
            .dirty_paths()
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
        let ran = self
            .sandbox
            .execute(
                self.guard.root(),
                command,
                &runner_environment(),
                timeout,
                &self.redactor,
            )
            .await;
        for path in self.dirty_paths().await.unwrap_or_default() {
            if !dirty_before.contains(&path) {
                self.command_artifacts.insert(path);
            }
        }
        let res = ran?;

        // Snapshot tracked test files on disk for deterministic Red-to-Green verification.
        let mut snapshots = BTreeMap::new();
        walk_files_in_workspace(self.guard.root(), self.guard.root(), &mut |rel| {
            let rel_str = rel.to_string_lossy().into_owned();
            if rel_str.contains("test") || rel_str.contains("spec") {
                let content = fs::read_to_string(self.guard.root().join(rel)).ok();
                snapshots.insert(rel_str, content);
            }
        });
        repro.record_command(command, res.exit_code, res.timed_out, snapshots);

        // As Node answers: a command's exit code, or its running out of time, is a result
        // the model reads with the output, not a failure of the tool.
        let header = if res.timed_out {
            describe_command_timed_out(timeout, max_seconds, held_to_time_left)
        } else {
            let code = res
                .exit_code
                .map_or_else(|| "unknown".to_string(), |code| code.to_string());
            format!("Exit code: {code}")
        };
        Ok(format!("{header}\n{}", res.output.trim())
            .trim()
            .to_string())
    }
}

/// A command's time limit as the model reads it, as Node's `describeAgentCommandTimeout`
/// writes it: "2 minutes", "90 seconds", "1 second".
pub fn describe_command_timeout(timeout: Duration) -> String {
    let seconds = timeout.as_secs_f64().round() as u64;
    let (count, unit) = if seconds >= 60 && seconds.is_multiple_of(60) {
        (seconds / 60, "minute")
    } else {
        (seconds, "second")
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The tool the model asks the person something with.
pub(super) const ASK_QUESTION_TOOL_NAME: &str = "ask_question";

/// The longest question kept (Node's `MAX_QUESTION_LENGTH`).
pub(super) const MAX_QUESTION_LENGTH: usize = 4_000;

/// The question the model asks the person in `calls`, if it asks one (Node's
/// `readQuestion`).
pub(super) fn read_question(calls: &[LlmToolCall]) -> Option<String> {
    calls
        .iter()
        .filter(|call| call.name == ASK_QUESTION_TOOL_NAME)
        .filter_map(|call| call.arguments.get("question").and_then(Value::as_str))
        .map(str::trim)
        .find(|question| !question.is_empty())
        .map(|question| question.chars().take(MAX_QUESTION_LENGTH).collect())
}

/// A workspace file operation that failed, as the model is told of it.
pub(super) fn io_error(error: std::io::Error) -> CodeAgentError {
    CodeAgentError::Io(error.to_string())
}

pub(super) fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CodeAgentError> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CodeAgentError::WorkspaceRefused(format!("missing string argument `{key}`")))
}

/// Hands `visitor` each file under `dir`, by its path below `root`. `.git`, a symlink, a
/// special file, a directory that cannot be read and an entry gone before it is looked
/// at are all passed over.
pub(crate) fn walk_files_in_workspace(root: &Path, dir: &Path, visitor: &mut dyn FnMut(&Path)) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(".git")
        {
            continue;
        }
        let path = entry.path();
        match fs::symlink_metadata(&path).map(|meta| meta.file_type()) {
            Ok(kind) if kind.is_dir() => walk_files_in_workspace(root, &path, visitor),
            Ok(kind) if kind.is_file() => visitor(path.strip_prefix(root).unwrap_or(&path)),
            _ => {}
        }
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
    /// Final Red-to-Green reproduction status.
    pub reproduction_status: FixReproductionStatus,
    /// Any test-weakening findings detected.
    pub test_weakening_findings: Vec<TestWeakeningFinding>,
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
        !(self.sandbox.config().mode == SandboxRuntimeMode::Host
            && self.sandbox.config().require_isolated_sandbox)
    }

    pub(super) fn run_state(&self) -> std::sync::MutexGuard<'_, AgentRunState> {
        self.run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Keeps the limits a model's answer carried, and the run's deadline they give.
    pub(super) fn note_limits(&self, limits: Option<&Value>) {
        let Some(limits) = limits.and_then(CodeAgentRunLimits::from_value) else {
            return;
        };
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
    /// still working (Node's `startAgentCommandKeepAlive`).
    pub(super) async fn keeping_run_alive<T>(
        &self,
        task_id: &str,
        work: impl Future<Output = T>,
    ) -> T {
        let mut work = std::pin::pin!(work);
        let mut beats = tokio::time::interval_at(
            tokio::time::Instant::now() + self.keep_alive_interval,
            self.keep_alive_interval,
        );
        beats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                done = &mut work => return done,
                _ = beats.tick() => self.server.keep_run_alive(task_id).await,
            }
        }
    }

    /// Runs the agent on `prompt` (the task as its handler words it, with everything the
    /// server sent about it) inside `workspace_dir`. Opens no pull request.
    pub fn run_with_prompt<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        workspace_dir: &'a Path,
        prompt: &'a str,
    ) -> BoxedFuture<'a, Result<CodeAgentRunOutcome, CodeAgentError>> {
        Box::pin(self.run_session(ctx, workspace_dir, "", false, Some(prompt)))
    }

    /// Builds and tests the change in `workspace_dir` with the repository's setup, build
    /// and test commands, each for up to [`VERIFICATION_COMMAND_TIMEOUT`]; when one
    /// fails, asks the agent to repair its change (at most
    /// [`MAX_VERIFICATION_REPAIR_ATTEMPTS`] times) and runs them again (Node's
    /// `BuildVerification.verifyWithRepairs`).
    pub fn verify_with_repairs<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        workspace_dir: &'a Path,
        original_prompt: &'a str,
    ) -> BoxedFuture<'a, VerificationOutcome> {
        Box::pin(self.verify_and_repair(ctx, workspace_dir, original_prompt))
    }

    pub(super) async fn verify_and_repair(
        &self,
        ctx: &CodeFixTaskContext,
        workspace_dir: &Path,
        original_prompt: &str,
    ) -> VerificationOutcome {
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
        let mut failure = self.run_verification(&commands, workspace_dir).await;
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
            let before = self.list_dirty_paths(workspace_dir).await;
            let repaired = self
                .run_session(ctx, workspace_dir, "", false, Some(&prompt))
                .await;
            for path in self.list_dirty_paths(workspace_dir).await {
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
            failure = self.run_verification(&commands, workspace_dir).await;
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

    /// Every changed or new path of `workspace_dir`, as git lists them.
    pub(super) async fn list_dirty_paths(&self, workspace_dir: &Path) -> Vec<String> {
        git_changed_files(workspace_dir, &self.redactor)
            .await
            .unwrap_or_default()
    }

    /// Runs `commands` in order; the first that does not pass, or none.
    pub(super) async fn run_verification(
        &self,
        commands: &[(&'static str, String)],
        workspace_dir: &Path,
    ) -> Option<VerificationFailure> {
        for (label, command) in commands {
            let failed = |tail: String| VerificationFailure {
                stage: (*label).to_string(),
                command: command.clone(),
                output_tail: tail,
            };
            match self
                .sandbox
                .execute(
                    workspace_dir,
                    command,
                    &runner_environment(),
                    VERIFICATION_COMMAND_TIMEOUT,
                    &self.redactor,
                )
                .await
            {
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

    /// Runs a full server-mediated code-fix session inside `workspace_dir`.
    pub fn run<'a>(
        &'a self,
        ctx: &'a CodeFixTaskContext,
        workspace_dir: &'a Path,
        head_branch: &'a str,
        open_pr_when_changed: bool,
    ) -> BoxedFuture<'a, Result<CodeAgentRunOutcome, CodeAgentError>> {
        Box::pin(self.run_session(ctx, workspace_dir, head_branch, open_pr_when_changed, None))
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

    #[allow(clippy::too_many_arguments)]
    async fn wind_down_stopped_session(
        &self,
        task_id: &str,
        stop: RunStop,
        limits: &CodeAgentRunLimits,
        tools_rt: &WorkspaceToolRuntime,
        messages: &mut Vec<LlmMessage>,
        detector: &mut AgentLoopDetector,
        fit: &mut ConversationFit,
        turns: &mut usize,
        final_summary: &mut String,
    ) -> Result<(), CodeAgentError> {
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

    #[allow(clippy::too_many_arguments)]
    async fn execute_session_tool_calls(
        &self,
        task_id: &str,
        tool_calls: &[LlmToolCall],
        can_run_cmds: bool,
        allows_ask_question: bool,
        tools_rt: &mut WorkspaceToolRuntime,
        repro: &mut ReproductionStateMachine,
        messages: &mut Vec<LlmMessage>,
    ) -> Vec<AgentLoopToolCall> {
        let mut round_calls = Vec::new();
        for tc in tool_calls {
            // As Node: a call past the run's time or its tool calls is answered, not made.
            let refusal = {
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
            };
            if refusal.is_none() {
                self.run_state().tool_calls_made += 1;
            }
            let (output, is_error) = if let Some(text) = refusal {
                (text, true)
            } else if tc.name == "run_command" && !can_run_cmds {
                ("run_command is not available on this Runner. Make the change with the file tools (read_file, edit_file, write_file, search_files and the others); the repository's own CI and the reviewer build and test it after the pull request opens.".to_string(), true)
            } else if WORKSPACE_TOOL_NAMES.contains(&tc.name.as_str()) {
                let work =
                    tools_rt.execute_tool(&tc.name, &tc.arguments, allows_ask_question, repro);
                // A command may run for long: the run is kept alive while it does.
                if tc.name == "run_command" {
                    self.keeping_run_alive(task_id, work).await
                } else {
                    work.await
                }
            } else {
                match self
                    .server
                    .run_telemetry_tool(task_id, &tc.name, tc.arguments.clone())
                    .await
                {
                    Ok(out) => (self.redactor.redact(&out, &[]), false),
                    Err(e) => (e.to_string(), true),
                }
            };

            if let Some(log) = &self.task_log {
                let verb = if is_error { "failed" } else { "ran" };
                log.tool_call(
                    &tc.name,
                    &format!("Tool {} {verb}", tc.name),
                    &tc.arguments,
                    &output,
                );
            }

            messages.push(LlmMessage {
                role: "tool".to_string(),
                content: output.clone(),
                tool_calls: Vec::new(),
                tool_call_id: Some(tc.id.clone()),
            });

            round_calls.push(AgentLoopToolCall {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
                output,
                is_error,
            });
        }
        round_calls
    }

    async fn run_session(
        &self,
        ctx: &CodeFixTaskContext,
        workspace_dir: &Path,
        head_branch: &str,
        open_pr_when_changed: bool,
        prompt: Option<&str>,
    ) -> Result<CodeAgentRunOutcome, CodeAgentError> {
        // The registry has a handler for every task type.
        let handler = self
            .registry
            .get(ctx.task_type)
            .ok_or(CodeAgentError::UnknownTaskType(format!(
                "{:?}",
                ctx.task_type
            )))?;

        let guard = CodeAgentWorkspaceGuard::new(workspace_dir)?;
        let instructions = read_repository_instructions(&guard);
        let mut tools_rt =
            WorkspaceToolRuntime::new(guard, self.sandbox.clone(), self.redactor.clone());
        let mut detector = AgentLoopDetector::new();
        let mut fit = ConversationFit::default();

        let can_run_cmds = self.can_run_commands();
        let repro_enabled = handler.supports_reproduction && can_run_cmds;
        let skip_reason = if handler.supports_reproduction && !can_run_cmds {
            Some("Command execution unavailable on un-sandboxed Global Runner.".to_string())
        } else {
            None
        };
        let mut repro = ReproductionStateMachine::new(repro_enabled, skip_reason);

        // As Node: the system prompt holds the task, the repository's own instructions
        // and how to work with the tools; one user message starts the run.
        let task_prompt = prompt.map_or_else(|| handler.build_prompt(ctx), ToOwned::to_owned);
        let system_prompt = build_system_prompt(&SystemPromptOptions {
            task_prompt: &task_prompt,
            instructions: instructions.as_ref(),
            checks_change: !handler.posts_github_review,
            can_run_commands: can_run_cmds,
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

        {
            let mut run = self.run_state();
            if run.started.is_none() {
                let now = Instant::now();
                run.started = Some(now);
                run.deadline = now.checked_add(Duration::from_secs(
                    run.limits.time_limit_minutes().saturating_mul(60),
                ));
            }
        }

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
                    &mut messages,
                    &mut detector,
                    &mut fit,
                    &mut turns,
                    &mut final_summary,
                )
                .await?;
                break;
            }
            turns += 1;
            tools_rt.set_command_limits(max_seconds, deadline);
            let tool_defs = code_agent_tool_definitions(
                can_run_cmds.then_some(max_seconds),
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
                        &format!("asked: {}", question.chars().take(200).collect::<String>()),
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
                    can_run_cmds,
                    handler.allows_ask_question,
                    &mut tools_rt,
                    &mut repro,
                    &mut messages,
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

        let (repro_status, weakening_findings, _) = repro.finalize();

        // The change is built and tested before it is pushed, by the caller
        // (`verify_with_repairs`), whose result decides what the pull request says.
        let build_verification = None;

        let (changed_files, left_out) = tools_rt.modified_files().await;
        if left_out > 0 {
            self.log_info(&format!(
                "Excluded {left_out} path(s) produced by run_command (build output, caches) from the change set."
            ));
        }

        let pull_request_url = if open_pr_when_changed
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
                    head_branch: head_branch.to_string(),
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
            reproduction_status: repro_status,
            test_weakening_findings: weakening_findings,
            build_verification,
            pull_request_url,
            changed_files,
        })
    }
}
