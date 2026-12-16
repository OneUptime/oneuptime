//! The limits of the coding agent's model calls (Node's `CodeFixAgentCompletion` and
//! `Types/AI/CodeAgentRunLimits`).
//!
//! A run has the limits every OneUptime AI run has: no cap on its model calls, tool calls or
//! tokens unless its project set one, and a time limit - the project's, else the default -
//! from when it was claimed. The server holds the run to the ones it can count, not trusting
//! the worker: its model calls and tokens from its own AI Logs, so the count survives a
//! restarted worker, and its time from its start. With every answer it tells the worker the
//! limits and what the run has used (`limits`), so the worker winds down before them; a
//! Runner from before those limits reads `budget` instead.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};

use crate::governance::{normalize_cap, AIAgentRunLimits, AIRunStopReason};
use crate::store::{ProjectRunLimitSettings, RunCompletionUsage};

/// Once a run's time is up, a call is still served - without tools, so it can only be the
/// run's answer - for this long (`CODE_AGENT_ANSWER_GRACE_MS`): the worker winds down at the
/// deadline, and needs that one call to say what it changed.
pub const CODE_AGENT_ANSWER_GRACE_MS: i64 = 5 * 60 * 1000;

/// The calls a Runner from before the run limits winds down on (`LEGACY_MAX_COMPLETION_CALLS`),
/// or the project's cap when lower. The server holds no run to it.
pub const LEGACY_MAX_COMPLETION_CALLS: u64 = 40;

/// The output tokens such a Runner winds down on (`LEGACY_MAX_OUTPUT_TOKENS`).
pub const LEGACY_MAX_OUTPUT_TOKENS: u64 = 100_000;

/// The production telemetry calls such a Runner winds down on
/// (`LEGACY_MAX_TELEMETRY_TOOL_CALLS`), or the project's cap when lower.
pub const LEGACY_MAX_TELEMETRY_TOOL_CALLS: u64 = 12;

/// How long one command of a code task may run when its project set nothing
/// (`DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES`).
pub const DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES: u64 = 10;

/// The shortest Time Limit per Command (`MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES`).
const MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES: u64 = 1;

/// The longest (`MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES`).
const MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES: u64 = 120;

/// A code task's limits (`AIRunLimitsReader.read` with `isCodeTask`): the run's, and how long
/// one of its commands may run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodeRunLimits {
    /// The run's caps and time limit.
    pub run: AIAgentRunLimits,
    /// The project's Time Limit per Command, when it set one.
    pub command_time_limit_in_minutes: Option<u64>,
}

impl CodeRunLimits {
    /// From what the project set (`AIAgentRunLimitsHelper.fromSettings`; a code task has no
    /// lane). A project that could not be read (`None`) runs with the defaults - no cap, the
    /// default time limit - rather than not at all.
    pub fn from_settings(settings: Option<&ProjectRunLimitSettings>) -> Self {
        let Some(settings) = settings else {
            return Self::default();
        };
        Self {
            run: AIAgentRunLimits::from_project_settings(
                settings.max_model_calls,
                settings.max_tool_calls,
                settings.max_tokens,
                settings.time_limit_in_minutes,
            ),
            // `normalizeCommandTimeLimitInMinutes`: a cap, held between a minute and two hours.
            command_time_limit_in_minutes: normalize_cap(settings.command_time_limit_in_minutes)
                .map(|minutes| {
                    minutes.clamp(
                        MIN_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
                        MAX_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES,
                    )
                }),
        }
    }

    /// How long one command may run, in minutes (`getCommandTimeLimitInMinutes`).
    pub fn command_time_limit_in_minutes(&self) -> u64 {
        self.command_time_limit_in_minutes
            .unwrap_or(DEFAULT_AI_RUN_COMMAND_TIME_LIMIT_IN_MINUTES)
    }

    /// When the run's time is up, in epoch milliseconds: none for a run whose start is not
    /// recorded, which no time limit is held to here.
    pub fn deadline_at_ms(&self, started_at: Option<DateTime<Utc>>) -> Option<i64> {
        started_at.map(|started_at| self.run.deadline_at_ms(started_at.timestamp_millis()))
    }
}

/// Whether a run may make one more model call (`CodeAgentLimitDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeAgentLimitDecision {
    /// Served, with the tools the worker offered.
    Allowed,
    /// Served as the run's answer: without tools, since its time is up.
    AnswerWithoutTools,
    /// Refused: why, naming the setting.
    Refused(String),
}

/// Whether a run that has made `model_calls` and counted `tokens` may make one more model call
/// at `now_ms` (`evaluateRunLimits`). Only the caps the project set count, and the time limit:
/// none is reached by a run that does as much as its work needs. In order:
///
/// - its model calls reach the project's cap: refused;
/// - its tokens reach the project's cap: refused;
/// - its time is up for longer than [`CODE_AGENT_ANSWER_GRACE_MS`]: refused;
/// - its time is up: served, without tools - the run's answer.
pub fn evaluate_run_limits(
    limits: &AIAgentRunLimits,
    model_calls: u64,
    tokens: u64,
    now_ms: i64,
    deadline_at_ms: Option<i64>,
) -> CodeAgentLimitDecision {
    if limits.max_llm_calls.is_some_and(|max| model_calls >= max) {
        return CodeAgentLimitDecision::Refused(limits.refusal(AIRunStopReason::ModelCalls));
    }
    if limits.max_tokens.is_some_and(|max| tokens >= max) {
        return CodeAgentLimitDecision::Refused(limits.refusal(AIRunStopReason::Tokens));
    }
    if let Some(deadline_at_ms) = deadline_at_ms {
        if now_ms >= deadline_at_ms.saturating_add(CODE_AGENT_ANSWER_GRACE_MS) {
            return CodeAgentLimitDecision::Refused(limits.refusal(AIRunStopReason::TimeLimit));
        }
        if now_ms >= deadline_at_ms {
            return CodeAgentLimitDecision::AnswerWithoutTools;
        }
    }
    CodeAgentLimitDecision::Allowed
}

/// What a run has used, the call an answer goes with included.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CodeAgentRunUsage {
    /// Its model calls.
    pub model_calls_used: u64,
    /// The production telemetry calls the server ran for it.
    pub tool_calls_used: u64,
    /// Its tokens, as OneUptime counts them (`AiTokenCount`).
    pub tokens_used: u64,
    /// The tokens of the call the answer goes with.
    pub last_call_tokens: u64,
}

impl CodeAgentRunUsage {
    /// The run's usage once a call counting `call_tokens` is answered: what its AI Logs held
    /// before the call, and the call.
    pub fn after_call(before: &RunCompletionUsage, tool_calls: u64, call_tokens: u64) -> Self {
        Self {
            model_calls_used: before.completion_calls.saturating_add(1),
            tool_calls_used: tool_calls,
            tokens_used: before.tokens().saturating_add(call_tokens),
            last_call_tokens: call_tokens,
        }
    }
}

/// The limits the server tells the agent with an answer, and what the run has used
/// (`CodeAgentRunLimitsUtil.build`): a cap left out is `null`, and so are the deadline and the
/// time left of a run whose start is not recorded.
pub fn answer_limits(
    limits: &CodeRunLimits,
    started_at: Option<DateTime<Utc>>,
    usage: &CodeAgentRunUsage,
    now_ms: i64,
) -> Value {
    let deadline_at_ms = limits.deadline_at_ms(started_at);
    json!({
        "maxModelCalls": limits.run.max_llm_calls,
        "maxToolCalls": limits.run.max_tool_calls,
        "maxTokens": limits.run.max_tokens,
        "timeLimitInMinutes": limits.run.time_limit_in_minutes(),
        "timeLimitSource": limits.run.time_limit_source,
        "commandTimeLimitInMinutes": limits.command_time_limit_in_minutes(),
        "deadlineAt": deadline_at_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|deadline| deadline.to_rfc3339_opts(SecondsFormat::Millis, true)),
        "timeLeftMs": deadline_at_ms.map(|deadline| deadline.saturating_sub(now_ms).max(0)),
        "modelCallsUsed": usage.model_calls_used,
        "toolCallsUsed": usage.tool_calls_used,
        "tokensUsed": usage.tokens_used,
        "lastCallTokens": usage.last_call_tokens,
    })
}

/// What a Runner from before the run limits is told (`buildLegacyBudget`): the numbers it
/// always wound down on, or the project's caps when they are lower. `completion_calls` counts
/// this call.
pub fn legacy_budget(
    limits: &AIAgentRunLimits,
    completion_calls: u64,
    output_tokens: u64,
    tool_calls: u64,
) -> Value {
    json!({
        "completionCallsUsed": completion_calls.saturating_add(tool_calls),
        "maxCompletionCalls": limits
            .max_llm_calls
            .unwrap_or(LEGACY_MAX_COMPLETION_CALLS)
            .min(LEGACY_MAX_COMPLETION_CALLS),
        "outputTokensUsed": output_tokens,
        "maxOutputTokens": LEGACY_MAX_OUTPUT_TOKENS,
        "toolCallsUsed": tool_calls,
        "maxToolCalls": limits
            .max_tool_calls
            .unwrap_or(LEGACY_MAX_TELEMETRY_TOOL_CALLS)
            .min(LEGACY_MAX_TELEMETRY_TOOL_CALLS),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::AIRunTimeLimitSource;

    const MINUTE_MS: i64 = 60_000;

    fn settings() -> ProjectRunLimitSettings {
        ProjectRunLimitSettings {
            max_model_calls: Some(3),
            max_tool_calls: Some(20),
            max_tokens: Some(10_000),
            time_limit_in_minutes: Some(30),
            command_time_limit_in_minutes: Some(500),
        }
    }

    #[test]
    fn a_project_that_set_nothing_or_cannot_be_read_runs_with_the_defaults() {
        let defaults = CodeRunLimits::from_settings(None);
        assert_eq!(defaults.run, AIAgentRunLimits::default());
        assert_eq!(defaults.command_time_limit_in_minutes(), 10);
        let unset = CodeRunLimits::from_settings(Some(&ProjectRunLimitSettings::default()));
        assert_eq!(unset, defaults);
        // A value the server would never have saved is no cap.
        let odd = CodeRunLimits::from_settings(Some(&ProjectRunLimitSettings {
            max_model_calls: Some(0),
            max_tokens: Some(-5),
            time_limit_in_minutes: Some(0),
            command_time_limit_in_minutes: Some(0),
            ..ProjectRunLimitSettings::default()
        }));
        assert_eq!(odd, defaults);
    }

    #[test]
    fn the_projects_caps_and_time_limits_are_read_as_node_reads_them() {
        let limits = CodeRunLimits::from_settings(Some(&settings()));
        assert_eq!(limits.run.max_llm_calls, Some(3));
        assert_eq!(limits.run.max_tool_calls, Some(20));
        assert_eq!(limits.run.max_tokens, Some(10_000));
        assert_eq!(limits.run.time_limit_in_minutes(), 30);
        assert_eq!(limits.run.time_limit_source, AIRunTimeLimitSource::Project);
        // A Time Limit per Command past two hours is held to it; a day is the most per run.
        assert_eq!(limits.command_time_limit_in_minutes(), 120);
        let long = CodeRunLimits::from_settings(Some(&ProjectRunLimitSettings {
            time_limit_in_minutes: Some(10_000),
            ..ProjectRunLimitSettings::default()
        }));
        assert_eq!(long.run.time_limit_in_minutes(), 1440);
    }

    #[test]
    fn a_call_past_a_cap_or_the_grace_is_refused_and_one_past_the_deadline_answers() {
        let limits = CodeRunLimits::from_settings(Some(&settings())).run;
        let deadline = Some(30 * MINUTE_MS);
        assert_eq!(
            evaluate_run_limits(&limits, 2, 9_999, 0, deadline),
            CodeAgentLimitDecision::Allowed
        );
        assert_eq!(
            evaluate_run_limits(&limits, 3, 0, 0, deadline),
            CodeAgentLimitDecision::Refused(
                "This run has made 3 model calls, this project's limit per run, so it may make no more. Change it in Project Settings → AI → AI Features → More settings → Limits per run.".to_string()
            )
        );
        assert_eq!(
            evaluate_run_limits(&limits, 0, 10_000, 0, deadline),
            CodeAgentLimitDecision::Refused(
                "This run has used this project's limit of 10,000 tokens per run, so it may make no more calls. Change it in Project Settings → AI → AI Features → More settings → Limits per run.".to_string()
            )
        );
        assert_eq!(
            evaluate_run_limits(&limits, 0, 0, 30 * MINUTE_MS, deadline),
            CodeAgentLimitDecision::AnswerWithoutTools
        );
        assert_eq!(
            evaluate_run_limits(&limits, 0, 0, 35 * MINUTE_MS - 1, deadline),
            CodeAgentLimitDecision::AnswerWithoutTools
        );
        assert_eq!(
            evaluate_run_limits(&limits, 0, 0, 35 * MINUTE_MS, deadline),
            CodeAgentLimitDecision::Refused(
                "This run has reached its time limit of 30 minutes, so it may make no more calls. Change it in Project Settings → AI → AI Features → More settings → Limits per run.".to_string()
            )
        );
        // A run whose start is not recorded is held to no time limit here.
        assert_eq!(
            evaluate_run_limits(&AIAgentRunLimits::default(), 500, 9_000_000, i64::MAX, None),
            CodeAgentLimitDecision::Allowed
        );
    }

    #[test]
    fn the_answer_says_the_limits_and_what_the_run_used() -> Result<(), String> {
        let limits = CodeRunLimits::from_settings(Some(&settings()));
        let started_at =
            DateTime::<Utc>::from_timestamp_millis(1_800_000_000_000).ok_or("a start time")?;
        let usage = CodeAgentRunUsage {
            model_calls_used: 2,
            tool_calls_used: 1,
            tokens_used: 900,
            last_call_tokens: 400,
        };
        let now_ms = started_at.timestamp_millis() + 10 * MINUTE_MS;
        assert_eq!(
            answer_limits(&limits, Some(started_at), &usage, now_ms),
            json!({
                "maxModelCalls": 3,
                "maxToolCalls": 20,
                "maxTokens": 10_000,
                "timeLimitInMinutes": 30,
                "timeLimitSource": "Project",
                "commandTimeLimitInMinutes": 120,
                "deadlineAt": "2027-01-15T08:30:00.000Z",
                "timeLeftMs": 20 * MINUTE_MS,
                "modelCallsUsed": 2,
                "toolCallsUsed": 1,
                "tokensUsed": 900,
                "lastCallTokens": 400,
            })
        );
        let unstarted = answer_limits(&CodeRunLimits::default(), None, &usage, now_ms);
        assert_eq!(unstarted["maxModelCalls"], Value::Null);
        assert_eq!(unstarted["timeLimitInMinutes"], json!(120));
        assert_eq!(unstarted["timeLimitSource"], json!("Default"));
        assert_eq!(unstarted["deadlineAt"], Value::Null);
        assert_eq!(unstarted["timeLeftMs"], Value::Null);
        Ok(())
    }

    #[test]
    fn an_older_runner_is_told_its_old_budget_or_the_projects_lower_caps() {
        let default = legacy_budget(&AIAgentRunLimits::default(), 5, 1_000, 2);
        assert_eq!(
            default,
            json!({
                "completionCallsUsed": 7,
                "maxCompletionCalls": 40,
                "outputTokensUsed": 1_000,
                "maxOutputTokens": 100_000,
                "toolCallsUsed": 2,
                "maxToolCalls": 12,
            })
        );
        let capped = legacy_budget(
            &CodeRunLimits::from_settings(Some(&settings())).run,
            1,
            0,
            0,
        );
        assert_eq!(capped["maxCompletionCalls"], json!(3));
        assert_eq!(capped["maxToolCalls"], json!(12));
    }
}
