//! The production telemetry the server reads for a coding agent's run (Node's
//! `CodeAgentTelemetry`): `/ai-agent-data/get-telemetry-tools` and
//! `/ai-agent-data/run-telemetry-tool`.
//!
//! The worker names only its run: a code-fix run, running, claimed by the agent that asks. Each
//! call is counted by the server on the run's `toolCallCount`, by one conditional update
//! (`AIRunService.reserveCodeAgentToolCall`), so neither a restarted worker nor two calls at
//! once get past the project's limit of tool calls per run. A call is held only to the run's
//! own limits: that one, and - since nothing would read what a query returns - a run that may
//! make no more model calls (its time is up, or the project's model calls or tokens per run
//! are reached). What a call returns is cut at [`MAX_TELEMETRY_TOOL_OUTPUT_CHARS`]: it goes into
//! every later completion of the run. A read that fails, or takes longer than
//! [`TELEMETRY_TOOL_TIMEOUT`], is answered as an error result the model reads.
//!
//! The tools themselves live in [`super::agent_telemetry_tools`] (Node's
//! `CodeAgentTelemetryTools`), and what each run may read in [`super::telemetry_scope`]
//! (`CodeAgentTelemetryScope.getOffer`: the repository's services, narrowed by the pull request's
//! read audience).

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::agent_completion::{answer_limits, legacy_budget, CodeAgentRunUsage, CodeRunLimits};
use super::profile_evidence::with_commas;
use crate::code_task::present::{utf16_len, utf16_prefix};
use crate::governance::{AIAgentRunLimits, AIRunStopReason};
use crate::store::RunCompletionUsage;

/// The longest a call's result runs, in UTF-16 units (`MAX_TELEMETRY_TOOL_OUTPUT_CHARS`).
pub const MAX_TELEMETRY_TOOL_OUTPUT_CHARS: usize = 12_000;

/// How long one call may read before it is answered with a timeout
/// (`TELEMETRY_TOOL_TIMEOUT_MS`).
pub const TELEMETRY_TOOL_TIMEOUT: Duration = Duration::from_secs(45);

/// What follows a result cut at [`MAX_TELEMETRY_TOOL_OUTPUT_CHARS`].
const TRUNCATED_NOTICE: &str =
    "\n… [truncated: narrow the query - a shorter window, one service, fewer paths]";

/// Whether a run may make one more production telemetry call (`evaluateToolCall`): only a
/// limit the run really has refuses one, in this order - the project's tool calls per run; its
/// time; the project's model calls per run; its tokens per run. The refusal names the setting,
/// for the model.
pub fn evaluate_tool_call(
    limits: &AIAgentRunLimits,
    model_calls: u64,
    tokens: u64,
    tool_calls: u64,
    now_ms: i64,
    deadline_at_ms: Option<i64>,
) -> Result<(), String> {
    let refuse = |reason| {
        Err(format!(
            "{} Finish with what you have.",
            limits.refusal(reason)
        ))
    };
    if limits.max_tool_calls.is_some_and(|max| tool_calls >= max) {
        return refuse(AIRunStopReason::ToolCalls);
    }
    if deadline_at_ms.is_some_and(|deadline| now_ms >= deadline) {
        return refuse(AIRunStopReason::TimeLimit);
    }
    if limits.max_llm_calls.is_some_and(|max| model_calls >= max) {
        return refuse(AIRunStopReason::ModelCalls);
    }
    if limits.max_tokens.is_some_and(|max| tokens >= max) {
        return refuse(AIRunStopReason::Tokens);
    }
    Ok(())
}

/// Why a call was not counted (`reserveCodeAgentToolCall` changed no row): the run is at the
/// project's limit, or it moved on.
pub fn not_counted_refusal(max_tool_calls: Option<u64>) -> String {
    match max_tool_calls {
        Some(max) => format!(
            "This run may make no more production telemetry calls: it has reached this project's limit of {} tool calls per run, or it is no longer running. Finish with what you have.",
            with_commas(max as f64)
        ),
        None => "This run is no longer running, so it may make no more production telemetry calls."
            .to_string(),
    }
}

/// What a read that failed or timed out (`readWithTimeout`) is answered with.
pub fn failed_read_output(tool_name: &str, message: &str) -> String {
    format!(
        "Error: {tool_name} could not read production telemetry ({message}). Continue with what you have."
    )
}

/// `output` as the worker is given it: cut at [`MAX_TELEMETRY_TOOL_OUTPUT_CHARS`], with a
/// notice saying how to ask for less, and whether it was cut. A character is never split.
pub fn clip_output(output: String) -> (String, bool) {
    if utf16_len(&output) <= MAX_TELEMETRY_TOOL_OUTPUT_CHARS {
        return (output, false);
    }
    let mut clipped = utf16_prefix(&output, MAX_TELEMETRY_TOOL_OUTPUT_CHARS).to_string();
    clipped.push_str(TRUNCATED_NOTICE);
    (clipped, true)
}

/// The run's limits and what it has used (`describeLimits`), for an answer: `limits` for a
/// current worker, `budget` for one from before the run limits. `tool_calls` counts the call
/// the answer goes with.
pub fn describe_limits(
    limits: &CodeRunLimits,
    started_at: Option<DateTime<Utc>>,
    usage: &RunCompletionUsage,
    tool_calls: u64,
    now_ms: i64,
) -> (Value, Value) {
    let used = CodeAgentRunUsage {
        model_calls_used: usage.completion_calls,
        tool_calls_used: tool_calls,
        tokens_used: usage.tokens(),
        last_call_tokens: 0,
    };
    (
        answer_limits(limits, started_at, &used, now_ms),
        legacy_budget(
            &limits.run,
            usage.completion_calls,
            usage.output_tokens,
            tool_calls,
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governance::AiRunLimitSettings;

    fn limits(
        max_tool_calls: Option<f64>,
        max_model_calls: Option<f64>,
        max_tokens: Option<f64>,
    ) -> AIAgentRunLimits {
        let settings = AiRunLimitSettings {
            max_model_calls,
            max_tool_calls,
            max_tokens,
            time_limit_in_minutes: Some(30.0),
            ..AiRunLimitSettings::default()
        };
        AIAgentRunLimits::from_settings(&settings, None)
    }

    #[test]
    fn a_call_is_refused_only_by_a_limit_the_run_has_in_nodes_order() {
        let none = limits(None, None, None);
        assert_eq!(
            evaluate_tool_call(&none, 500, 9_000_000, 300, 0, None),
            Ok(())
        );

        let all = limits(Some(5.0), Some(10.0), Some(1_000.0));
        let tool_calls = evaluate_tool_call(&all, 10, 1_000, 5, 10, Some(5))
            .err()
            .unwrap_or_default();
        assert!(
            tool_calls.starts_with("This run has made 5 tool calls"),
            "{tool_calls}"
        );
        assert!(
            tool_calls.ends_with(" Finish with what you have."),
            "{tool_calls}"
        );

        let time = evaluate_tool_call(&all, 10, 1_000, 4, 10, Some(10))
            .err()
            .unwrap_or_default();
        assert!(
            time.starts_with("This run has reached its time limit of 30 minutes"),
            "{time}"
        );

        let model_calls = evaluate_tool_call(&all, 10, 1_000, 4, 9, Some(10))
            .err()
            .unwrap_or_default();
        assert!(
            model_calls.starts_with("This run has made 10 model calls"),
            "{model_calls}"
        );

        let tokens = evaluate_tool_call(&all, 9, 1_000, 4, 9, Some(10))
            .err()
            .unwrap_or_default();
        assert!(
            tokens.starts_with("This run has used this project's limit of 1,000 tokens"),
            "{tokens}"
        );

        assert_eq!(evaluate_tool_call(&all, 9, 999, 4, 9, Some(10)), Ok(()));
    }

    #[test]
    fn a_call_not_counted_says_why_with_the_limit_written_as_node_writes_it() {
        assert_eq!(
            not_counted_refusal(Some(1_500)),
            "This run may make no more production telemetry calls: it has reached this project's limit of 1,500 tool calls per run, or it is no longer running. Finish with what you have."
        );
        assert_eq!(
            not_counted_refusal(None),
            "This run is no longer running, so it may make no more production telemetry calls."
        );
        assert_eq!(
            failed_read_output("search_logs", "the read timed out"),
            "Error: search_logs could not read production telemetry (the read timed out). Continue with what you have."
        );
    }

    #[test]
    fn a_long_result_is_cut_with_a_notice_and_never_inside_a_character() {
        let short = "a".repeat(MAX_TELEMETRY_TOOL_OUTPUT_CHARS);
        assert_eq!(clip_output(short.clone()), (short, false));

        let (clipped, is_clipped) = clip_output("b".repeat(MAX_TELEMETRY_TOOL_OUTPUT_CHARS + 1));
        assert!(is_clipped);
        assert_eq!(
            clipped,
            format!(
                "{}{TRUNCATED_NOTICE}",
                "b".repeat(MAX_TELEMETRY_TOOL_OUTPUT_CHARS)
            )
        );

        // An emoji is two UTF-16 units: one that would straddle the cut is left out whole.
        let (clipped, _) = clip_output(format!(
            "{}\u{1F600}tail",
            "c".repeat(MAX_TELEMETRY_TOOL_OUTPUT_CHARS - 1)
        ));
        assert_eq!(
            clipped,
            format!(
                "{}{TRUNCATED_NOTICE}",
                "c".repeat(MAX_TELEMETRY_TOOL_OUTPUT_CHARS - 1)
            )
        );
    }

    #[test]
    fn the_limits_count_the_runs_model_calls_and_this_call() {
        let limits = CodeRunLimits::from_settings(None);
        let usage = RunCompletionUsage {
            completion_calls: 3,
            output_tokens: 40,
            by_model: Vec::new(),
        };
        let (told, budget) = describe_limits(&limits, None, &usage, 2, 0);
        assert_eq!(told["modelCallsUsed"], 3);
        assert_eq!(told["toolCallsUsed"], 2);
        assert_eq!(told["lastCallTokens"], 0);
        assert_eq!(told["maxToolCalls"], Value::Null);
        assert_eq!(budget["toolCallsUsed"], 2);
        assert_eq!(budget["completionCallsUsed"], 5);
        assert_eq!(budget["outputTokensUsed"], 40);
    }
}
