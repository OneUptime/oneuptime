//! Server-mediated `InHouseCodeAgent`, all 17 Code-Fix `TaskHandlers`,
//! all 13 `/api/ai-agent*` backend client endpoints, `CodeAgentWorkspaceGuard`,
//! `AgentLoopDetector`, Red-to-Green `ReproductionVerification`, `BuildVerification`,
//! and fail-closed `RunnerSandboxDriver` (`ou-runbook::code_agent`).

mod backend_client;
mod production_telemetry;
mod repository_profile;
mod reproduction;
mod runtime;
mod sandbox;
mod sandbox_check;
mod sandbox_settings;
mod verification;

pub use backend_client::*;
pub use production_telemetry::*;
pub(crate) use reproduction::{reproduction_instructions, reproduction_section};
pub use reproduction::{
    CommandRun, Reproduction, ReproductionPhaseState, ReproductionStateMachine,
};
pub use runtime::*;
pub use sandbox::*;
pub use sandbox_check::*;
pub use verification::*;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use thiserror::Error;

// ============================================================================
// Constants
// ============================================================================

/// Capabilities advertised on every `/api/ai-agent*` request.
pub const RUNNER_CODE_FIX_CAPABILITIES: &[&str] = &[
    "serverOpensPullRequests",
    "keepsPrivateRecordsOutOfPullRequests",
];

/// The field the capabilities are sent in (`RUNNER_CODE_FIX_CAPABILITIES_FIELD`).
pub const RUNNER_CODE_FIX_CAPABILITIES_FIELD: &str = "codeFixCapabilities";

/// Max characters a single tool result may return directly into the model context.
pub const MAX_TOOL_OUTPUT_CHARS: usize = 20_000;
/// Max characters a single `write_file` call may write to disk.
pub const MAX_WRITE_FILE_CHARS: usize = 2_000_000;
/// Default sandbox container image.
pub const DEFAULT_SANDBOX_IMAGE: &str = "node:22-bookworm-slim";
/// Default container mount target for the ephemeral workspace.
pub const DEFAULT_SANDBOX_WORKSPACE_MOUNT: &str = "/workspace";
/// Default non-root UID:GID inside the sandbox container.
pub const DEFAULT_SANDBOX_USER: &str = "65532:65532";
/// Heartbeat `hostInfo` key carrying the Runner's code-agent sandbox posture (`RUNNER_SANDBOX_HOST_INFO_KEY`).
pub const RUNNER_SANDBOX_HOST_INFO_KEY: &str = "codeAgentSandbox";
/// Default PIDs limit.
pub const DEFAULT_SANDBOX_PIDS_LIMIT: u32 = 256;
/// Minimum PIDs limit (`MIN_SANDBOX_PIDS_LIMIT`).
pub const MIN_SANDBOX_PIDS_LIMIT: u32 = 16;
/// Maximum PIDs limit (`MAX_SANDBOX_PIDS_LIMIT`).
pub const MAX_SANDBOX_PIDS_LIMIT: u32 = 4096;
/// Default CPU quota.
pub const DEFAULT_SANDBOX_CPUS: f64 = 2.0;
/// Minimum CPU quota (`MIN_SANDBOX_CPUS`).
pub const MIN_SANDBOX_CPUS: f64 = 0.25;
/// Maximum CPU quota (`MAX_SANDBOX_CPUS`).
pub const MAX_SANDBOX_CPUS: f64 = 16.0;
/// Default memory limit in MiB.
pub const DEFAULT_SANDBOX_MEMORY_MB: u32 = 2048;
/// Minimum memory limit in MiB (`MIN_SANDBOX_MEMORY_MB`).
pub const MIN_SANDBOX_MEMORY_MB: u32 = 128;
/// Maximum memory limit in MiB (`MAX_SANDBOX_MEMORY_MB`).
pub const MAX_SANDBOX_MEMORY_MB: u32 = 32_768;
/// Default `/tmp` tmpfs size in MiB.
pub const DEFAULT_SANDBOX_TMPFS_SIZE_MB: u32 = 512;
/// Minimum `/tmp` tmpfs size in MiB (`MIN_SANDBOX_TMPFS_SIZE_MB`).
pub const MIN_SANDBOX_TMPFS_SIZE_MB: u32 = 32;
/// Maximum `/tmp` tmpfs size in MiB (`MAX_SANDBOX_TMPFS_SIZE_MB`).
pub const MAX_SANDBOX_TMPFS_SIZE_MB: u32 = 8_192;
/// Default OCI runtime for gVisor.
pub const DEFAULT_GVISOR_RUNTIME: &str = "runsc";
/// Default OCI runtime for Kata Containers.
pub const DEFAULT_KATA_RUNTIME: &str = "kata-runtime";

/// Refusal message when `host` mode is attempted on a Global Runner.
pub const UNSANDBOXED_GLOBAL_RUNNER_REFUSAL: &str =
    "Refused: un-sandboxed host command execution is not permitted on a Global Runner. Configure and verify a container or microVM sandbox driver (docker, podman, gvisor, or kata) to enable command execution.";

/// A future made and boxed in this crate. A public `async fn` awaited from several crates
/// is compiled into each of them; one returning this is compiled here, once.
pub type BoxedFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Loop detector threshold for identical failing tool calls.
pub const REPEATED_FAILURE_LIMIT: usize = 3;
/// Loop detector threshold for consecutive no-progress rounds before nudging.
pub const NO_PROGRESS_ROUNDS_BEFORE_NUDGE: usize = 3;
/// Loop detector threshold for consecutive no-progress rounds before stopping.
pub const NO_PROGRESS_ROUNDS_BEFORE_STOP: usize = 5;

/// All 13 workspace tools implemented by `InHouseCodeAgent`.
pub const WORKSPACE_TOOL_NAMES: &[&str] = &[
    "read_file",
    "edit_file",
    "write_file",
    "delete_file",
    "move_file",
    "list_directory",
    "find_files",
    "search_files",
    "git",
    "read_tool_output",
    "update_plan",
    "ask_question",
    "run_command",
];

/// All 13 core `/api/ai-agent*` backend endpoints (+ telemetry & queue-size helpers).
pub const BACKEND_AI_AGENT_ENDPOINTS: &[&str] = &[
    "/api/ai-agent/alive",
    "/api/ai-agent-task/get-pending-task",
    "/api/ai-agent-task/update-task-status",
    "/api/ai-agent-data/get-exception-details",
    "/api/ai-agent-data/get-code-repositories",
    "/api/ai-agent-data/get-instrumentation-task-details",
    "/api/ai-agent-data/get-github-task-details",
    "/api/ai-agent-data/get-code-task-details",
    "/api/ai-agent-data/get-repository-token",
    "/api/ai-agent-data/open-pull-request",
    "/api/ai-agent-data/record-pull-request",
    "/api/ai-agent-data/post-github-review",
    "/api/ai-agent-data/llm-completion",
];

// ============================================================================
// Errors
// ============================================================================

/// Errors raised across the code-agent, workspace guard, and sandbox driver.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodeAgentError {
    /// Workspace boundary violation (path traversal, symlink escape, `.git` write).
    #[error("workspace guard refused: {0}")]
    WorkspaceRefused(String),
    /// Sandbox posture or runtime refusal.
    #[error("sandbox refused: {0}")]
    SandboxRefused(String),
    /// Backend HTTP or redirect security error.
    #[error("backend API error: {0}")]
    BackendError(String),
    /// Unknown task type.
    #[error("unknown code-fix task type: {0}")]
    UnknownTaskType(String),
    /// I/O error.
    #[error("I/O error: {0}")]
    Io(String),
    /// A git command that failed, or a Git server this Runner may not reach, in words a
    /// person can act on.
    #[error("{0}")]
    Git(String),
    /// Something the OneUptime server was asked for and refused, in its words.
    #[error("{0}")]
    Refused(String),
    /// A model call the OneUptime server did not answer with a completion, in its words.
    #[error("{}", .0.message)]
    ModelCall(ModelCallFailure),
    /// A tool call of the model's that failed or was refused, with what the task's log says of it.
    #[error("{output}")]
    ToolCall {
        /// What the model reads.
        output: String,
        /// What the log says: every member of the project reads it, so it holds no file's text
        /// and nothing a command printed.
        narration: String,
    },
}

impl CodeAgentError {
    /// This error as a tool call ends with it, `narration` being what the task's log says.
    pub(crate) fn narrated(self, narration: impl Into<String>) -> Self {
        Self::ToolCall {
            output: self.to_string(),
            narration: narration.into(),
        }
    }
}

/// A model call the OneUptime server did not answer with a completion (Node's
/// `LlmCompletionError`), with what the agent needs to decide whether to make it again
/// (`code_agent_retry`): the server's words - a provider's error, a limit the run reached, a run
/// no longer running - or why it gave no answer, the status it answered with, and the kind of
/// failure it named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCallFailure {
    /// What went wrong: the server's words when it answered, else why it did not.
    pub message: String,
    /// The HTTP status the server answered with; none when it never answered.
    pub status: Option<u16>,
    /// The kind of failure the server named (`failureKind`), when it did.
    pub failure_kind: Option<String>,
    /// The call got no answer before its time ran out.
    pub timed_out: bool,
}

impl From<crate::git_command_error::GitCommandError> for CodeAgentError {
    fn from(error: crate::git_command_error::GitCommandError) -> Self {
        Self::Git(error.to_string())
    }
}

// ============================================================================
// Runner Environment Sanitization (Code-Fix & Runner Own Env)
// ============================================================================

pub(super) const RUNNER_OWN_ENV_PREFIX: &str = "ONEUPTIME_RUNNER_";
pub(super) const RUNNER_OWN_ENV_EXACT: &[&str] = &["ONEUPTIME_INGESTION_KEY", "ONEUPTIME_SECRET"];
pub(super) const CODE_FIX_PIPELINE_ENV_EXACT: &[&str] =
    &["GIT_ASKPASS", "ONEUPTIME_GIT_ACCESS_TOKEN"];

/// Returns `true` if `name` is one of the Runner's own credential/config variables.
pub fn is_runner_own_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.starts_with(RUNNER_OWN_ENV_PREFIX) || RUNNER_OWN_ENV_EXACT.contains(&upper.as_str())
}

/// Strips every Runner-owned environment variable from `base`.
pub fn without_runner_own_environment(base: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    base.iter()
        .filter(|(k, _)| !is_runner_own_env_name(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The Runner's own environment, as Node's `process.env` reads it (text that is not
/// UTF-8 read as such): what a code-fix command's environment is taken from, as Node's
/// `getCodeFixCommandEnvironment` takes it, the sandbox leaving out what it may not have.
pub(super) fn runner_environment() -> BTreeMap<String, String> {
    std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Builds the sanitized environment for code-fix commands (strips Runner own env
/// plus `GIT_ASKPASS` and `ONEUPTIME_GIT_ACCESS_TOKEN`, sets `CI=true`).
pub fn code_fix_command_environment(base: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = without_runner_own_environment(base);
    env.retain(|k, _| {
        let up = k.to_ascii_uppercase();
        !CODE_FIX_PIPELINE_ENV_EXACT.contains(&up.as_str())
    });
    env.insert("CI".to_string(), "true".to_string());
    env
}

#[cfg(test)]
mod context_window_tests {
    use super::*;
    use std::time::{Duration, Instant};

    const TOOLS: usize = 12_000;

    #[test]
    fn the_answers_room_is_the_servers_most_or_a_quarter_of_a_small_window() {
        assert_eq!(answer_tokens_for_window(1_000_000), 16_384);
        assert_eq!(answer_tokens_for_window(200_000), 16_384);
        assert_eq!(answer_tokens_for_window(65_536), 16_384);
        assert_eq!(answer_tokens_for_window(32_000), 8_000);
        assert_eq!(answer_tokens_for_window(8_000), 2_000);
        assert_eq!(answer_tokens_for_window(2_048), 1_024);
    }

    #[test]
    fn a_32000_token_window_holds_the_conversation_and_the_tools_beside_the_answer() {
        let chars = context_chars_for_window(32_000, TOOLS);
        assert_eq!(
            chars,
            ((32_000 - 8_000) as f64 * 3.0 * 0.85).floor() as usize - TOOLS
        );
        assert!((chars + TOOLS) as u64 / CHARS_PER_TOKEN + 8_000 <= 32_000);
    }

    #[test]
    fn a_window_keeps_less_or_more_than_the_default_as_it_holds() {
        // A 128,000-token window keeps less than the default, which could overflow it.
        let chars = context_chars_for_window(128_000, TOOLS);
        assert!(chars < DEFAULT_MAX_CONTEXT_CHARS);
        assert!((chars + TOOLS) as u64 / CHARS_PER_TOKEN + 16_384 <= 128_000);
        // A 200,000-token window keeps more.
        assert!(context_chars_for_window(200_000, TOOLS) > DEFAULT_MAX_CONTEXT_CHARS);
        // A 1,000,000-token window keeps up to the ceiling, twice the default.
        assert_eq!(MAX_CODE_AGENT_CONTEXT_CHARS, 2 * DEFAULT_MAX_CONTEXT_CHARS);
        assert_eq!(
            context_chars_for_window(1_000_000, TOOLS),
            MAX_CODE_AGENT_CONTEXT_CHARS
        );
        // A window too small for the tools alone is held to the floor.
        assert_eq!(context_chars_for_window(4_096, TOOLS), MIN_CONTEXT_CHARS);
        // The tool definitions take their room: more of them, a smaller conversation.
        assert!(context_chars_for_window(64_000, 25_000) < context_chars_for_window(64_000, 5_000));
    }

    #[test]
    fn a_wait_that_would_end_past_the_runs_time_and_its_answers_grace_is_not_made() {
        let now = Instant::now();
        // A run whose time is up now still has five minutes for its last answer: a wait of a
        // minute and a fifth fits, one of six minutes does not.
        assert!(!ends_too_late(now, Duration::from_secs(72), Some(now)));
        assert!(ends_too_late(now, Duration::from_secs(360), Some(now)));
        assert!(ends_too_late(now, Duration::from_secs(300), Some(now)));
        // With an hour left, both fit.
        let later = now.checked_add(Duration::from_secs(3_600));
        assert!(!ends_too_late(now, Duration::from_secs(360), later));
        // A run whose deadline nobody set waits.
        assert!(!ends_too_late(now, Duration::from_secs(360), None));
    }

    #[test]
    fn a_number_is_written_with_its_thousands() {
        assert_eq!(with_thousands(0), "0");
        assert_eq!(with_thousands(999), "999");
        assert_eq!(with_thousands(32_000), "32,000");
        assert_eq!(with_thousands(1_047_576), "1,047,576");
    }
}
