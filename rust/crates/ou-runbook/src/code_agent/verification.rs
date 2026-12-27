//! `AgentLoopDetector` and `BuildVerification`.

use super::*;
#[cfg(any(test, feature = "testkit"))]
use crate::governance::SecretRedactor;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(any(test, feature = "testkit"))]
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
#[cfg(any(test, feature = "testkit"))]
use std::path::Path;
use std::time::Duration;

// ============================================================================
// AgentLoopDetector (cyrb53 Fingerprinting & No-Progress Streak Tracking)
// ============================================================================

/// Outcome returned after recording a model tool-call round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentLoopVerdict {
    /// Progress observed; keep running.
    Continue,
    /// `NO_PROGRESS_ROUNDS_BEFORE_NUDGE` reached; inject a course-correction nudge.
    Nudge,
    /// Hard stop (`REPEATED_FAILURE_LIMIT` or `NO_PROGRESS_ROUNDS_BEFORE_STOP`).
    Stop,
}

/// One tool execution observed by `AgentLoopDetector`.
#[derive(Debug, Clone)]
pub struct AgentLoopToolCall {
    /// Tool name.
    pub name: String,
    /// Tool JSON arguments.
    pub arguments: Value,
    /// Tool output returned to the model.
    pub output: String,
    /// Whether the tool returned an error.
    pub is_error: bool,
}

/// Stable cyrb53 fingerprint matching `Common/Types/AI/AgentLoopDetector.ts`.
pub fn fingerprint_text(text: &str) -> String {
    let mut h1: u32 = 0xdead_beef;
    let mut h2: u32 = 0x41c6_ce57;
    for unit in text.encode_utf16() {
        let code = u32::from(unit);
        h1 = (h1 ^ code).wrapping_mul(2_654_435_761);
        h2 = (h2 ^ code).wrapping_mul(1_597_334_677);
    }
    h1 = (h1 ^ (h1 >> 16)).wrapping_mul(2_246_822_507);
    h1 ^= (h2 ^ (h2 >> 13)).wrapping_mul(3_266_489_909);
    h2 = (h2 ^ (h2 >> 16)).wrapping_mul(2_246_822_507);
    h2 ^= (h1 ^ (h1 >> 13)).wrapping_mul(3_266_489_909);
    format!("{:x}{:x}:{}", h2, h1, text.encode_utf16().count())
}

/// A tool call's arguments written one way however the model wrote them, as Node's
/// `canonicalArguments` writes them: arguments sent as JSON text are read as JSON, so
/// `{"b":1,"a":2}` and `{ "a": 2, "b": 1 }` are one call, and other text is compared
/// trimmed.
pub fn canonical_arguments(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            serde_json::from_str::<Value>(trimmed)
                .map_or_else(|_| trimmed.to_string(), |parsed| canonical_json(&parsed))
        }
        other => canonical_json(other),
    }
}

/// A JSON value written with its object keys sorted, so equal values are written alike
/// (Node's `stableStringify`).
///
/// A number is written as it was read. Two spellings of one number (`1` and `1.0`),
/// equal to JavaScript, are two calls here; the arguments come from OneUptime as
/// JavaScript wrote them, which spells each number one way, so they never meet.
pub fn canonical_json(val: &Value) -> String {
    match val {
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let pairs: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::from(k.as_str()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", pairs.join(","))
        }
        // null, a boolean, a number or a string: as JSON writes it.
        scalar => scalar.to_string(),
    }
}

/// What a call's result is known by: the tool, its arguments however the model ordered or spaced
/// them, and what it returned (Node's `agentLoopResultKey`). The detector keeps one per result a
/// run saw, and forgets a result by it ([`AgentLoopDetector::forget_results`]).
pub fn agent_loop_result_key(name: &str, arguments: &Value, output: &str) -> String {
    format!(
        "{name}\0{}\0{}",
        fingerprint_text(&canonical_arguments(arguments)),
        fingerprint_text(output)
    )
}

/// Detects stuck or repeating agent loops across rounds.
#[derive(Debug, Default)]
pub struct AgentLoopDetector {
    pub(super) seen_results: HashSet<String>,
    pub(super) failure_counts: HashMap<String, usize>,
    pub(super) rounds_without_progress: usize,
    pub(super) nudged_this_streak: bool,
    // A call failed the same way REPEATED_FAILURE_LIMIT times: the run is stuck, whatever
    // it learns after, so every round with calls stops it from then on (Node's
    // `repeatedFailure`).
    pub(super) repeated_failure: bool,
    pub(super) stop_reason: Option<String>,
}

impl AgentLoopDetector {
    /// Creates a new detector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Why the detector stopped the run, once it has, in Node's words (`describeStop`).
    pub fn stop_reason(&self) -> Option<&str> {
        self.stop_reason.as_deref()
    }

    /// What the model is told when it should change course (Node's
    /// `getNudgeInstruction`).
    pub fn nudge_instruction(&self) -> String {
        format!(
            "Your last {} rounds of tool calls returned only results you had already seen. Do not repeat them: try a different approach, or answer with what you have.",
            self.rounds_without_progress
        )
    }

    /// Forgets the results the run's conversation has left out to stay inside the model's
    /// context window, by their keys ([`agent_loop_result_key`]): the model no longer has them,
    /// so a call made again to get one back is progress, not a circle (Node's `forgetResults`).
    ///
    /// Only those: a result the model still has is still seen, and the rounds without progress
    /// go on counting, so a run that repeats a long command whose answer never changes is still
    /// told to change course, and then stopped, however often its conversation is cut. The
    /// failures counted stay counted too: a call that keeps failing the same way is stuck.
    pub fn forget_results<'a>(&mut self, result_keys: impl IntoIterator<Item = &'a String>) {
        for key in result_keys {
            self.seen_results.remove(key);
        }
    }

    /// Evaluates one round of tool calls and returns `Continue`, `Nudge`, or `Stop`.
    pub fn record_round(&mut self, calls: &[AgentLoopToolCall]) -> AgentLoopVerdict {
        if calls.is_empty() {
            return AgentLoopVerdict::Continue;
        }
        let mut made_progress = false;

        for call in calls {
            let key = agent_loop_result_key(&call.name, &call.arguments, &call.output);
            if self.seen_results.insert(key.clone()) {
                made_progress = true;
            }
            if call.is_error {
                let count = self.failure_counts.entry(key).or_insert(0);
                *count += 1;
                if *count >= REPEATED_FAILURE_LIMIT && !self.repeated_failure {
                    self.repeated_failure = true;
                    self.stop_reason = Some(format!(
                        "{} failed the same way {} times with the same arguments",
                        call.name, *count
                    ));
                }
            }
        }

        if self.repeated_failure {
            return AgentLoopVerdict::Stop;
        }

        if made_progress {
            self.rounds_without_progress = 0;
            self.nudged_this_streak = false;
            return AgentLoopVerdict::Continue;
        }

        self.rounds_without_progress += 1;
        if self.rounds_without_progress >= NO_PROGRESS_ROUNDS_BEFORE_STOP {
            self.stop_reason = Some(format!(
                "{} rounds of tool calls in a row returned nothing new",
                self.rounds_without_progress
            ));
            return AgentLoopVerdict::Stop;
        }
        if self.rounds_without_progress >= NO_PROGRESS_ROUNDS_BEFORE_NUDGE
            && !self.nudged_this_streak
        {
            self.nudged_this_streak = true;
            return AgentLoopVerdict::Nudge;
        }
        AgentLoopVerdict::Continue
    }
}

// ============================================================================
// BuildVerification
// ============================================================================

/// Outcome of running repository `setup`, `build`, and `test` commands inside `RunnerSandboxDriver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildVerificationReport {
    /// Whether all configured verification steps passed.
    pub passed: bool,
    /// Stage that failed, if any (`"setup"`, `"build"`, `"test"`).
    pub failed_stage: Option<String>,
    /// Combined redacted logs.
    pub output: String,
}

/// Runs repository setup, build, and test verification commands through `RunnerSandboxDriver`.
#[cfg(any(test, feature = "testkit"))]
#[allow(clippy::too_many_arguments)]
pub fn run_build_verification<'a>(
    driver: &'a RunnerSandboxDriver,
    workspace_dir: &'a Path,
    setup_cmd: Option<&'a str>,
    build_cmd: Option<&'a str>,
    test_cmd: Option<&'a str>,
    caller_env: &'a BTreeMap<String, String>,
    timeout: Duration,
    redactor: &'a SecretRedactor,
) -> BoxedFuture<'a, Result<BuildVerificationReport, CodeAgentError>> {
    Box::pin(verify_build(
        driver,
        workspace_dir,
        [
            (SETUP_STAGE, setup_cmd),
            ("build", build_cmd),
            ("test", test_cmd),
        ],
        caller_env,
        timeout,
        redactor,
    ))
}

#[cfg(any(test, feature = "testkit"))]
pub(super) async fn verify_build(
    driver: &RunnerSandboxDriver,
    workspace_dir: &Path,
    stages: [(&str, Option<&str>); 3],
    caller_env: &BTreeMap<String, String>,
    timeout: Duration,
    redactor: &SecretRedactor,
) -> Result<BuildVerificationReport, CodeAgentError> {
    let mut combined = String::new();
    for (stage, cmd_opt) in stages {
        let Some(cmd) = cmd_opt.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let res = driver
            .execute_stage(stage, workspace_dir, cmd, caller_env, timeout, redactor)
            .await?;
        combined.push_str(&format!("[{stage}] {}\n", res.output));
        if res.timed_out || res.exit_code != Some(0) {
            return Ok(BuildVerificationReport {
                passed: false,
                failed_stage: Some(stage.to_string()),
                output: combined,
            });
        }
    }
    Ok(BuildVerificationReport {
        passed: true,
        failed_stage: None,
        output: combined,
    })
}

/// How long each verification command may run (Node's `VERIFICATION_COMMAND_TIMEOUT_MS`).
pub const VERIFICATION_COMMAND_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// How many times the agent is asked to repair a change whose verification failed
/// (Node's `MAX_REPAIR_ATTEMPTS`).
pub const MAX_VERIFICATION_REPAIR_ATTEMPTS: usize = 2;

/// How much of a failed command's output is kept (Node's `OUTPUT_TAIL_CHARS`).
pub const VERIFICATION_OUTPUT_TAIL_CHARS: usize = 8_000;

/// What a change's verification says when the repository has no build or test commands
/// (Node's `NO_COMMANDS_VERIFICATION_SUMMARY`).
pub const NO_COMMANDS_VERIFICATION_SUMMARY: &str = "The AI builds and tests its change as it works, the way the repository says to (its AGENTS.md first), and its summary says which checks it ran. No build or test commands are set for this repository in OneUptime, so no separate pass ran after it.";

/// What the task's log says when this Runner may run no command (Node's
/// `GLOBAL_RUNNER_VERIFICATION_LOG`).
pub const NO_COMMANDS_RUNNER_VERIFICATION_LOG: &str = "This Runner runs no command here - not the repository's setup, build or test commands, and none the AI composes - because it has no isolated sandbox to run them in. The fix opens for review and your repository's own CI checks it; run a Runner of your own to have fixes built and tested on the Runner before the pull request opens.";

/// What a change's verification says when this Runner may run no command.
pub const NO_COMMANDS_RUNNER_VERIFICATION_SUMMARY: &str = "Not verified - this Runner does not build or test the change. The pull request opened for review; your repository's own CI checks the change. Run a Runner of your own (Runbooks -> Runners) to have fixes built and tested on the Runner before the pull request opens.";

/// How a change's verification went, as the server stores it with the pull request
/// (Node's `FixVerificationStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixVerificationStatus {
    /// The repository's setup, build and test commands all passed.
    Passed,
    /// One of them still failed after the repair attempts.
    Failed,
    /// None ran: there are none, or this Runner runs no command.
    Skipped,
}

impl FixVerificationStatus {
    /// The word the server takes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
        }
    }
}

/// The outcome of building and testing a change before it is pushed, with the repair
/// attempts it took (Node's `VerificationOutcome`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationOutcome {
    /// How it went.
    pub status: FixVerificationStatus,
    /// What it says, in a sentence or two.
    pub summary: String,
    /// How many times the agent was asked to repair the change.
    pub repair_attempts_used: usize,
    /// What each repair pass said it did.
    pub repair_summaries: Vec<String>,
    /// The paths the repair passes changed, measured against the tree as it stood after the
    /// commands ran: committed with the change, and nothing the commands left behind.
    pub repair_paths: Vec<String>,
    /// The step that failed last (`setup`, `build` or `test`).
    pub failed_stage: Option<String>,
    /// That step's command.
    pub failed_command: Option<String>,
    /// The end of that command's output.
    pub output_tail: Option<String>,
}

impl VerificationOutcome {
    pub(super) fn skipped(summary: &str) -> Self {
        Self {
            status: FixVerificationStatus::Skipped,
            summary: summary.to_string(),
            repair_attempts_used: 0,
            repair_summaries: Vec::new(),
            repair_paths: Vec::new(),
            failed_stage: None,
            failed_command: None,
            output_tail: None,
        }
    }

    /// The section a pull request's description ends with (Node's
    /// `BuildVerification.buildPullRequestBodySection`).
    pub fn pull_request_body_section(&self) -> String {
        let repairs = if self.repair_summaries.is_empty() {
            String::new()
        } else {
            let listed: String = self
                .repair_summaries
                .iter()
                .enumerate()
                .map(|(index, summary)| format!("\n{}. {summary}", index + 1))
                .collect();
            format!("\n\n**Repair passes**\n{listed}")
        };
        match self.status {
            FixVerificationStatus::Passed => {
                format!("\n\n## ✅ Verification\n\n{}{repairs}", self.summary)
            }
            FixVerificationStatus::Failed => {
                let output = self
                    .output_tail
                    .as_deref()
                    .filter(|tail| !tail.is_empty())
                    .map(|tail| {
                        format!(
                            "\n\n<details><summary>Failing output (tail)</summary>\n\n```\n{}\n```\n\n</details>",
                            last_chars(tail, 3_000)
                        )
                    })
                    .unwrap_or_default();
                format!(
                    "\n\n## ⚠️ Verification failed\n\n{}{repairs}{output}",
                    self.summary
                )
            }
            FixVerificationStatus::Skipped => format!("\n\n## ℹ️ Verification\n\n{}", self.summary),
        }
    }

    /// The same outcome as a [`BuildVerificationReport`].
    pub fn report(&self) -> BuildVerificationReport {
        BuildVerificationReport {
            passed: self.status != FixVerificationStatus::Failed,
            failed_stage: self.failed_stage.clone(),
            output: self.output_tail.clone().unwrap_or_default(),
        }
    }
}

/// The repository's verification commands in the order they run: setup, build, test
/// (blank ones left out).
pub fn verification_commands(ctx: &CodeFixTaskContext) -> Vec<(&'static str, String)> {
    [
        (SETUP_STAGE, ctx.setup_command.as_deref()),
        ("build", ctx.build_command.as_deref()),
        ("test", ctx.test_command.as_deref()),
    ]
    .into_iter()
    .filter_map(|(label, command)| {
        command
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(|command| (label, command.to_string()))
    })
    .collect()
}

/// A verification command that did not pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationFailure {
    /// `setup`, `build` or `test`.
    pub stage: String,
    /// Its command.
    pub command: String,
    /// The end of its output, and why it failed.
    pub output_tail: String,
}

/// What the agent is asked when its change failed verification (Node's
/// `BuildVerification.buildRepairPrompt`).
pub fn build_repair_prompt(original_prompt: &str, failure: &VerificationFailure) -> String {
    [
        "Your previous changes in this repository FAILED verification.".to_string(),
        String::new(),
        format!("The repository's {} command failed:", failure.stage),
        "```".to_string(),
        failure.command.clone(),
        "```".to_string(),
        String::new(),
        "Output (tail):".to_string(),
        "```".to_string(),
        if failure.output_tail.is_empty() {
            "(no output captured)".to_string()
        } else {
            failure.output_tail.clone()
        },
        "```".to_string(),
        String::new(),
        "Fix the failure by adjusting YOUR changes (or adding what they are missing).".to_string(),
        "Do NOT weaken, skip, or delete existing tests to make them pass, and do".to_string(),
        "not change the verification commands or CI configuration. Stay within".to_string(),
        "the scope of the original task, restated below for reference:".to_string(),
        String::new(),
        "---".to_string(),
        original_prompt.to_string(),
    ]
    .join("\n")
}

pub(super) fn last_chars(text: &str, count: usize) -> String {
    let total = text.chars().count();
    text.chars().skip(total.saturating_sub(count)).collect()
}

pub(super) fn truncate_for_summary(command: &str) -> String {
    if command.chars().count() <= 120 {
        return command.to_string();
    }
    format!("{}...", command.chars().take(117).collect::<String>())
}
