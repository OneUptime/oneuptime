//! Whether a merged AI app quality / tool-loop / cost fix pull request (`FixLlmQuality`, or a
//! `CodeRequest` opened from an `LlmBadAnswerSpike` / `LlmToolLoop` / `LlmCostRegression`
//! insight) actually improved production LLM metrics WITHOUT regressing latency (Node's
//! `LlmQualityFixVerdict.ts`, #13210).
//!
//! Guardrail precedence:
//! 1. LLM p99 latency non-regression applies to ALL 3 failure modes: even if bad-answer rate,
//!    tool loops, or cost/call dropped cleanly, a p99 latency spike (`>= 1.25x` AND `>= +250ms`
//!    over `>= 20` spans on both sides) downgrades the verdict to `Regressed`.
//! 2. On `CostRegression` fixes, a bad-answer rate spike (`>= 2x` AND `>= +5pp`) also downgrades
//!    to `Regressed` so cheaper routing or tighter `max_tokens` cannot verify by breaking answer
//!    quality.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, quote_name, watched_milliseconds,
    FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::change_impact::format_duration_ms;

/// Which LLM failure mode an `LlmQuality` production watch verifies (`LlmQualityFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LlmQualityFixKind {
    BadAnswerRate,
    ToolLoop,
    CostRegression,
}

impl LlmQualityFixKind {
    /// Its value on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadAnswerRate => "BadAnswerRate",
            Self::ToolLoop => "ToolLoop",
            Self::CostRegression => "CostRegression",
        }
    }
}

/// Thresholds for `LlmQuality` production verification (`LLM_QUALITY_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LlmQualityFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    pub baseline_days: i64,
    pub min_baseline_calls: u64,
    pub min_post_deploy_calls: u64,
    pub min_baseline_conversations: u64,
    pub min_post_deploy_conversations: u64,
    pub min_bad_answer_relative_drop: f64,
    pub min_bad_answer_absolute_drop_points: f64,
    pub near_zero_bad_answer_rate_percent: f64,
    pub min_tool_loop_rate_relative_drop: f64,
    pub min_turns_relative_drop: f64,
    pub min_cost_or_tokens_relative_drop: f64,
    pub p99_latency_ratio: f64,
    pub p99_latency_min_increase_ms: f64,
    pub min_latency_spans: u64,
    pub cost_fix_bad_answer_spike_ratio: f64,
    pub cost_fix_bad_answer_spike_min_points: f64,
}

/// Exact Node thresholds (`LLM_QUALITY_FIX_THRESHOLDS`).
pub const LLM_QUALITY_FIX_THRESHOLDS: LlmQualityFixThresholds = LlmQualityFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
    min_baseline_calls: 20,
    min_post_deploy_calls: 20,
    min_baseline_conversations: 10,
    min_post_deploy_conversations: 10,
    min_bad_answer_relative_drop: 0.3,
    min_bad_answer_absolute_drop_points: 3.0,
    near_zero_bad_answer_rate_percent: 1.0,
    min_tool_loop_rate_relative_drop: 0.5,
    min_turns_relative_drop: 0.25,
    min_cost_or_tokens_relative_drop: 0.15,
    p99_latency_ratio: 1.25,
    p99_latency_min_increase_ms: 250.0,
    min_latency_spans: 20,
    cost_fix_bad_answer_spike_ratio: 2.0,
    cost_fix_bad_answer_spike_min_points: 5.0,
};

/// Aggregate OpenTelemetry `gen_ai.*` measurements over a baseline or post-deploy window
/// (`LlmQualityMeasure`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlmQualityMeasure {
    pub call_count: u64,
    pub conversation_count: Option<u64>,
    pub bad_answer_count: Option<u64>,
    pub bad_answer_rate_percent: Option<f64>,
    pub looped_conversation_count: Option<u64>,
    pub tool_loop_rate_percent: Option<f64>,
    pub avg_turns_per_conversation: Option<f64>,
    pub avg_cost_per_call_usd: Option<f64>,
    pub avg_tokens_per_call: Option<f64>,
    pub avg_cost_per_conversation_usd: Option<f64>,
    pub avg_tokens_per_conversation: Option<f64>,
    pub p99_latency_ms: Option<f64>,
    pub latency_span_count: Option<u64>,
}

/// Target descriptor for human-readable verdict summaries (`describeLlmQualityTarget`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlmQualityTargetLabel<'a> {
    pub service_name: Option<&'a str>,
    pub model: Option<&'a str>,
    pub operation_name: Option<&'a str>,
    pub agent_name: Option<&'a str>,
    pub looped_tool_name: Option<&'a str>,
}

/// Outcome of the LLM p99 latency guardrail (`LlmLatencyGuardrailAssessment`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlmLatencyGuardrailAssessment {
    pub has_regression: bool,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

/// Outcome of the CostRegression answer-quality guardrail (`LlmCostQualityGuardrailAssessment`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlmCostQualityGuardrailAssessment {
    pub has_regression: bool,
    pub reason: Option<String>,
}

fn format_one_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    if (rounded - rounded.trunc()).abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        format!("{rounded:.1}")
    }
}

fn format_percent(percent: f64) -> String {
    if !percent.is_finite() {
        return "0%".to_string();
    }
    format!("{}%", format_one_decimal(percent))
}

fn format_usd(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0.00".to_string();
    }
    if usd >= 1.0 {
        return format!("${usd:.2}");
    }
    if usd >= 0.01 {
        return format!("${usd:.4}");
    }
    format!("${usd:.5}")
}

fn format_turns(turns: f64) -> String {
    if !turns.is_finite() || turns <= 0.0 {
        return "0".to_string();
    }
    format_one_decimal(turns)
}

fn format_tokens(tokens: f64) -> String {
    if !tokens.is_finite() || tokens <= 0.0 {
        return "0".to_string();
    }
    format_count(tokens.round())
}

fn resolve_bad_answer_rate_percent(measure: &LlmQualityMeasure) -> f64 {
    if let Some(rate) = measure.bad_answer_rate_percent.filter(|r| r.is_finite()) {
        return rate.clamp(0.0, 100.0);
    }
    if measure.call_count > 0 {
        if let Some(count) = measure.bad_answer_count {
            return ((count as f64 / measure.call_count as f64) * 100.0).clamp(0.0, 100.0);
        }
    }
    0.0
}

fn resolve_tool_loop_rate_percent(measure: &LlmQualityMeasure) -> f64 {
    if let Some(rate) = measure.tool_loop_rate_percent.filter(|r| r.is_finite()) {
        return rate.clamp(0.0, 100.0);
    }
    let conversations = measure.conversation_count.unwrap_or(0);
    if conversations > 0 {
        if let Some(looped) = measure.looped_conversation_count {
            return ((looped as f64 / conversations as f64) * 100.0).clamp(0.0, 100.0);
        }
    }
    0.0
}

/// Human-readable label of what an LLM quality fix targets (`describeLlmQualityTarget`).
pub fn describe_llm_quality_target(target: LlmQualityTargetLabel<'_>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(tool) = target.looped_tool_name.filter(|s| !s.is_empty()) {
        parts.push(format!("tool {tool}"));
    }
    if let Some(agent) = target.agent_name.filter(|s| !s.is_empty()) {
        parts.push(format!("agent {agent}"));
    } else if let Some(operation) = target.operation_name.filter(|s| !s.is_empty()) {
        parts.push(operation.to_string());
    }
    if let Some(model) = target.model.filter(|s| !s.is_empty()) {
        parts.push(model.to_string());
    }
    let service = target.service_name.filter(|s| !s.is_empty());
    if !parts.is_empty() {
        let joined = quote_name(&parts.join(" / "));
        if let Some(service_name) = service {
            return format!("{joined} in {}", quote_name(service_name));
        }
        return joined;
    }
    if let Some(service_name) = service {
        return format!("LLM calls in {}", quote_name(service_name));
    }
    "the targeted LLM calls".to_string()
}

/// Latency non-regression guardrail (`assessLlmLatencyGuardrail`): flags when post-deploy LLM
/// p99 latency increased by BOTH `>= p99_latency_ratio` AND `>= p99_latency_min_increase_ms`
/// across sufficient spans on both sides.
pub fn assess_llm_latency_guardrail(
    baseline: &LlmQualityMeasure,
    since_deploy: &LlmQualityMeasure,
) -> LlmLatencyGuardrailAssessment {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let base_spans = baseline.latency_span_count.unwrap_or(baseline.call_count);
    let after_spans = since_deploy
        .latency_span_count
        .unwrap_or(since_deploy.call_count);
    let (Some(base_p99_ms), Some(after_p99_ms)) =
        (baseline.p99_latency_ms, since_deploy.p99_latency_ms)
    else {
        return LlmLatencyGuardrailAssessment::default();
    };
    if !base_p99_ms.is_finite()
        || !after_p99_ms.is_finite()
        || base_p99_ms <= 0.0
        || base_spans < thresholds.min_latency_spans
        || after_spans < thresholds.min_latency_spans
    {
        return LlmLatencyGuardrailAssessment::default();
    }
    let increase_ms = after_p99_ms - base_p99_ms;
    let ratio = after_p99_ms / base_p99_ms;
    let detail = format!(
        "LLM p99 latency {} -> {}",
        format_duration_ms(base_p99_ms),
        format_duration_ms(after_p99_ms)
    );
    if ratio >= thresholds.p99_latency_ratio
        && increase_ms >= thresholds.p99_latency_min_increase_ms
    {
        return LlmLatencyGuardrailAssessment {
            has_regression: true,
            detail: Some(detail),
            reason: Some(format!(
                "LLM p99 latency regressed from {} to {} ({ratio:.2}x, +{})",
                format_duration_ms(base_p99_ms),
                format_duration_ms(after_p99_ms),
                format_duration_ms(increase_ms),
            )),
        };
    }
    LlmLatencyGuardrailAssessment {
        has_regression: false,
        reason: None,
        detail: Some(detail),
    }
}

/// Secondary answer-quality guardrail for `CostRegression` fixes (`assessCostFixQualityGuardrail`):
/// prevents a model-routing or `max_tokens` cut from settling as `Verified` when bad-answer rate
/// spiked sharply after deploy.
pub fn assess_cost_fix_quality_guardrail(
    baseline: &LlmQualityMeasure,
    since_deploy: &LlmQualityMeasure,
) -> LlmCostQualityGuardrailAssessment {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    if baseline.bad_answer_rate_percent.is_none()
        || since_deploy.bad_answer_rate_percent.is_none()
        || baseline.call_count < thresholds.min_baseline_calls
        || since_deploy.call_count < thresholds.min_post_deploy_calls
    {
        return LlmCostQualityGuardrailAssessment::default();
    }
    let before_rate = resolve_bad_answer_rate_percent(baseline);
    let after_rate = resolve_bad_answer_rate_percent(since_deploy);
    let delta_points = after_rate - before_rate;
    let floor_rate = before_rate
        .max((0.5 / (baseline.call_count.max(1) as f64)) * 100.0)
        .max(0.1);
    let ratio = after_rate / floor_rate;
    if delta_points >= thresholds.cost_fix_bad_answer_spike_min_points
        && ratio >= thresholds.cost_fix_bad_answer_spike_ratio
    {
        return LlmCostQualityGuardrailAssessment {
            has_regression: true,
            reason: Some(format!(
                "bad-answer rate jumped from {} to {} (+{})",
                format_percent(before_rate),
                format_percent(after_rate),
                format_percent(delta_points),
            )),
        };
    }
    LlmCostQualityGuardrailAssessment::default()
}

/// Rejects an unverifiable pre-merge baseline immediately before waiting for a deploy
/// (`decideLlmQualityBaseline`).
pub fn decide_llm_quality_baseline(
    kind: LlmQualityFixKind,
    baseline: &LlmQualityMeasure,
    target_label: &str,
    tool_loop_mode: Option<&str>,
    regression_driver: Option<&str>,
) -> Option<FixProductionVerdict> {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    match kind {
        LlmQualityFixKind::BadAnswerRate => {
            if baseline.call_count < thresholds.min_baseline_calls {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} recorded {} LLM calls in the {} days before the fix merged: too few to measure bad-answer rate against.",
                        capitalize(target_label),
                        format_count(baseline.call_count as f64),
                        thresholds.baseline_days,
                    ),
                )));
            }
            let baseline_rate = resolve_bad_answer_rate_percent(baseline);
            if baseline_rate <= 0.0 {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} had 0% bad answers in the {} days before the fix merged, leaving no baseline failure rate to verify a drop against.",
                        capitalize(target_label),
                        thresholds.baseline_days,
                    ),
                )));
            }
            None
        }
        LlmQualityFixKind::ToolLoop => {
            let conversations = baseline.conversation_count.unwrap_or(0);
            if conversations < thresholds.min_baseline_conversations {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} recorded {} conversations in the {} days before the fix merged: too few to measure tool-loop rate against.",
                        capitalize(target_label),
                        format_count(conversations as f64),
                        thresholds.baseline_days,
                    ),
                )));
            }
            let mode = tool_loop_mode.unwrap_or("repeated_tool_call");
            let loop_rate = resolve_tool_loop_rate_percent(baseline);
            let avg_turns = baseline.avg_turns_per_conversation.unwrap_or(0.0);
            if mode == "repeated_tool_call" && loop_rate <= 0.0 {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} had 0% looped conversations in the {} days before the fix merged, leaving no tool-loop baseline to verify against.",
                        capitalize(target_label),
                        thresholds.baseline_days,
                    ),
                )));
            }
            if mode == "turns_spike" && avg_turns <= 0.0 {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} had no baseline turns-per-conversation data before the fix merged, so turn reduction cannot be verified.",
                        capitalize(target_label),
                    ),
                )));
            }
            if mode == "both" && loop_rate <= 0.0 && avg_turns <= 0.0 {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} had no baseline tool-loop or turn-count signal before the fix merged, so improvement cannot be verified.",
                        capitalize(target_label),
                    ),
                )));
            }
            None
        }
        LlmQualityFixKind::CostRegression => {
            let is_conv_driver = matches!(
                regression_driver,
                Some("cost_per_conversation" | "tokens_per_conversation")
            );
            if is_conv_driver
                && baseline.conversation_count.unwrap_or(0) >= thresholds.min_baseline_conversations
            {
                let has_conv_signal = baseline.avg_cost_per_conversation_usd.unwrap_or(0.0) > 0.0
                    || baseline.avg_tokens_per_conversation.unwrap_or(0.0) > 0.0;
                if has_conv_signal {
                    return None;
                }
            }
            if baseline.call_count < thresholds.min_baseline_calls {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} recorded {} LLM calls in the {} days before the fix merged: too few to measure cost or tokens per call against.",
                        capitalize(target_label),
                        format_count(baseline.call_count as f64),
                        thresholds.baseline_days,
                    ),
                )));
            }
            let has_call_signal = baseline.avg_cost_per_call_usd.unwrap_or(0.0) > 0.0
                || baseline.avg_tokens_per_call.unwrap_or(0.0) > 0.0;
            if !has_call_signal {
                return Some(fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} reported no baseline cost or token usage before the fix merged, so cost/token reduction cannot be verified.",
                        capitalize(target_label),
                    ),
                )));
            }
            None
        }
    }
}

struct CostMetricPair {
    label: &'static str,
    baseline_value: f64,
    after_value: f64,
    format: fn(f64) -> String,
}

fn select_cost_metric_pair(
    baseline: &LlmQualityMeasure,
    since_deploy: &LlmQualityMeasure,
    regression_driver: Option<&str>,
) -> Option<CostMetricPair> {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let has_convs = baseline.conversation_count.unwrap_or(0)
        >= thresholds.min_baseline_conversations
        && since_deploy.conversation_count.unwrap_or(0) >= thresholds.min_post_deploy_conversations;

    if regression_driver == Some("cost_per_conversation") && has_convs {
        if let (Some(b), Some(a)) = (
            baseline.avg_cost_per_conversation_usd.filter(|v| *v > 0.0),
            since_deploy.avg_cost_per_conversation_usd,
        ) {
            return Some(CostMetricPair {
                label: "avg cost per conversation",
                baseline_value: b,
                after_value: a,
                format: format_usd,
            });
        }
    }
    if regression_driver == Some("tokens_per_conversation") && has_convs {
        if let (Some(b), Some(a)) = (
            baseline.avg_tokens_per_conversation.filter(|v| *v > 0.0),
            since_deploy.avg_tokens_per_conversation,
        ) {
            return Some(CostMetricPair {
                label: "avg tokens per conversation",
                baseline_value: b,
                after_value: a,
                format: format_tokens,
            });
        }
    }
    if regression_driver == Some("tokens_per_call") {
        if let (Some(b), Some(a)) = (
            baseline.avg_tokens_per_call.filter(|v| *v > 0.0),
            since_deploy.avg_tokens_per_call,
        ) {
            return Some(CostMetricPair {
                label: "avg tokens per call",
                baseline_value: b,
                after_value: a,
                format: format_tokens,
            });
        }
    }
    if let (Some(b), Some(a)) = (
        baseline.avg_cost_per_call_usd.filter(|v| *v > 0.0),
        since_deploy.avg_cost_per_call_usd,
    ) {
        return Some(CostMetricPair {
            label: "avg cost per call",
            baseline_value: b,
            after_value: a,
            format: format_usd,
        });
    }
    if let (Some(b), Some(a)) = (
        baseline.avg_tokens_per_call.filter(|v| *v > 0.0),
        since_deploy.avg_tokens_per_call,
    ) {
        return Some(CostMetricPair {
            label: "avg tokens per call",
            baseline_value: b,
            after_value: a,
            format: format_tokens,
        });
    }
    None
}

/// Inputs to [`decide_llm_quality_verdict`].
#[derive(Debug, Clone, Copy)]
pub struct LlmQualityVerdictInput<'a> {
    pub kind: LlmQualityFixKind,
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: &'a LlmQualityMeasure,
    pub since_deploy: Option<&'a LlmQualityMeasure>,
    pub deploy_label: &'a str,
    pub target_label: &'a str,
    pub tool_loop_mode: Option<&'a str>,
    pub regression_driver: Option<&'a str>,
}

/// Pure post-deploy verdict for `FixLlmQuality` and LLM insight fixes (`decideLlmQualityVerdict`).
pub fn decide_llm_quality_verdict(input: LlmQualityVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let watched_ms = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let is_over = watched_ms >= thresholds.max_watch_days * 24 * HOUR_IN_MS;

    let watching = |reason: &str| {
        fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the AI quality fix for {}; {reason}",
                capitalize(input.deploy_label),
                input.target_label,
            ),
        ))
    };

    let Some(since) = input
        .since_deploy
        .filter(|_| watched_ms >= thresholds.min_watch_hours * HOUR_IN_MS)
    else {
        return watching(
            "LLM metrics and latency guardrails will be compared once the fix has run for a day.",
        );
    };

    let since_window_words = format!(
        "in the {} since {} shipped the fix",
        describe_duration(watched_ms),
        input.deploy_label,
    );

    // Check sample floor for the active failure mode.
    if input.kind == LlmQualityFixKind::ToolLoop {
        let after_convs = since.conversation_count.unwrap_or(0);
        if after_convs < thresholds.min_post_deploy_conversations {
            if is_over {
                return fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} recorded {} conversations {since_window_words}: too few to verify tool-loop recovery.",
                        capitalize(input.target_label),
                        format_count(after_convs as f64),
                    ),
                ));
            }
            return watching(
                "there are not enough post-deploy conversations yet to compare tool loops.",
            );
        }
    } else {
        let is_conv_cost_driver = input.kind == LlmQualityFixKind::CostRegression
            && matches!(
                input.regression_driver,
                Some("cost_per_conversation" | "tokens_per_conversation")
            );
        let has_enough_convs = is_conv_cost_driver
            && since.conversation_count.unwrap_or(0) >= thresholds.min_post_deploy_conversations;
        if !has_enough_convs && since.call_count < thresholds.min_post_deploy_calls {
            if is_over {
                return fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{} recorded {} LLM calls {since_window_words}: too few to verify improvement.",
                        capitalize(input.target_label),
                        format_count(since.call_count as f64),
                    ),
                ));
            }
            return watching("there are not enough post-deploy LLM calls yet to compare.");
        }
    }

    // Latency non-regression guardrail takes precedence across ALL 3 failure modes.
    let latency_guardrail = assess_llm_latency_guardrail(input.baseline, since);
    if latency_guardrail.has_regression {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "Latency guardrail failed for {} {since_window_words}: {}.",
                input.target_label,
                latency_guardrail.reason.as_deref().unwrap_or_default(),
            ),
        ));
    }

    let latency_clause = latency_guardrail
        .detail
        .as_deref()
        .map(|detail| format!(" ({detail} — within latency guardrail)"))
        .unwrap_or_default();

    match input.kind {
        LlmQualityFixKind::BadAnswerRate => decide_bad_answer_rate_verdict(
            &input,
            since,
            &since_window_words,
            &latency_clause,
            is_over,
        ),
        LlmQualityFixKind::ToolLoop => {
            decide_tool_loop_verdict(&input, since, &since_window_words, &latency_clause, is_over)
        }
        LlmQualityFixKind::CostRegression => decide_cost_regression_verdict(
            &input,
            since,
            &since_window_words,
            &latency_clause,
            is_over,
        ),
    }
}

fn watching_verdict(deploy_label: &str, target_label: &str, reason: &str) -> FixProductionVerdict {
    fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Watching,
        format!(
            "{} shipped the AI quality fix for {}; {reason}",
            capitalize(deploy_label),
            target_label,
        ),
    ))
}

fn decide_bad_answer_rate_verdict(
    input: &LlmQualityVerdictInput<'_>,
    since: &LlmQualityMeasure,
    since_window_words: &str,
    latency_clause: &str,
    is_over: bool,
) -> FixProductionVerdict {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let before_rate = resolve_bad_answer_rate_percent(input.baseline);
    let after_rate = resolve_bad_answer_rate_percent(since);
    let drop_points = before_rate - after_rate;
    let relative_drop = if before_rate > 0.0 {
        drop_points / before_rate
    } else {
        0.0
    };
    let is_verified = relative_drop >= thresholds.min_bad_answer_relative_drop
        && (drop_points >= thresholds.min_bad_answer_absolute_drop_points
            || after_rate <= thresholds.near_zero_bad_answer_rate_percent);
    if is_verified {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "Bad-answer rate for {} fell from {} to {} {since_window_words} ({} calls){latency_clause}.",
                input.target_label,
                format_percent(before_rate),
                format_percent(after_rate),
                format_count(since.call_count as f64),
            ),
        ));
    }
    if after_rate >= before_rate {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "Bad-answer rate for {} is {} {since_window_words} ({} calls), vs {} before merge, so the fix did not reduce bad answers.",
                input.target_label,
                format_percent(after_rate),
                format_count(since.call_count as f64),
                format_percent(before_rate),
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "Bad-answer rate for {} moved from {} to {} {since_window_words}: a {}% drop, too small to confirm a lasting fix.",
                input.target_label,
                format_percent(before_rate),
                format_percent(after_rate),
                (relative_drop * 100.0).round() as i64,
            ),
        ));
    }
    watching_verdict(
        input.deploy_label,
        input.target_label,
        &format!(
            "bad-answer rate improved from {} to {}, but has not yet reached the {}% reduction target.",
            format_percent(before_rate),
            format_percent(after_rate),
            (thresholds.min_bad_answer_relative_drop * 100.0).round() as i64,
        ),
    )
}

fn decide_tool_loop_verdict(
    input: &LlmQualityVerdictInput<'_>,
    since: &LlmQualityMeasure,
    since_window_words: &str,
    latency_clause: &str,
    is_over: bool,
) -> FixProductionVerdict {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let mode = input.tool_loop_mode.unwrap_or("repeated_tool_call");
    let before_loop_rate = resolve_tool_loop_rate_percent(input.baseline);
    let after_loop_rate = resolve_tool_loop_rate_percent(since);
    let before_turns = input.baseline.avg_turns_per_conversation.unwrap_or(0.0);
    let after_turns = since.avg_turns_per_conversation.unwrap_or(0.0);
    let conv_count = since.conversation_count.unwrap_or(0);

    let checks_loops = matches!(mode, "repeated_tool_call" | "both") && before_loop_rate > 0.0;
    let checks_turns = matches!(mode, "turns_spike" | "both") && before_turns > 0.0;

    let loop_drop_ratio = if before_loop_rate > 0.0 {
        (before_loop_rate - after_loop_rate) / before_loop_rate
    } else {
        0.0
    };
    let turns_drop_ratio = if before_turns > 0.0 {
        (before_turns - after_turns) / before_turns
    } else {
        0.0
    };

    let loop_improved = !checks_loops
        || after_loop_rate == 0.0
        || loop_drop_ratio >= thresholds.min_tool_loop_rate_relative_drop;
    let turns_improved = !checks_turns || turns_drop_ratio >= thresholds.min_turns_relative_drop;

    let loop_regressed =
        checks_loops && after_loop_rate >= before_loop_rate && after_loop_rate > 0.0;
    let turns_regressed = checks_turns && after_turns >= before_turns;

    if loop_regressed || turns_regressed {
        let mut reasons = Vec::new();
        if loop_regressed {
            reasons.push(format!(
                "tool-loop rate stayed at {} vs {} baseline",
                format_percent(after_loop_rate),
                format_percent(before_loop_rate),
            ));
        }
        if turns_regressed {
            reasons.push(format!(
                "avg turns stayed at {} vs {} baseline",
                format_turns(after_turns),
                format_turns(before_turns),
            ));
        }
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "Agent loop metrics for {} did not improve {since_window_words} ({} conversations): {}.",
                input.target_label,
                format_count(conv_count as f64),
                reasons.join("; "),
            ),
        ));
    }
    if loop_improved && turns_improved && (checks_loops || checks_turns) {
        let mut details = Vec::new();
        if checks_loops {
            details.push(format!(
                "tool-loop rate fell from {} to {}",
                format_percent(before_loop_rate),
                format_percent(after_loop_rate),
            ));
        }
        if checks_turns {
            details.push(format!(
                "avg turns fell from {} to {}",
                format_turns(before_turns),
                format_turns(after_turns),
            ));
        }
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "Agent loop fix verified for {} {since_window_words} ({} conversations): {}{latency_clause}.",
                input.target_label,
                format_count(conv_count as f64),
                details.join(" and "),
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "Agent loop metrics for {} improved only slightly {since_window_words} (tool-loop rate {} -> {}, avg turns {} -> {}): too small to confirm a lasting fix.",
                input.target_label,
                format_percent(before_loop_rate),
                format_percent(after_loop_rate),
                format_turns(before_turns),
                format_turns(after_turns),
            ),
        ));
    }
    watching_verdict(
        input.deploy_label,
        input.target_label,
        "tool-loop and turn counts are trending lower, but have not yet crossed the verification threshold.",
    )
}

fn decide_cost_regression_verdict(
    input: &LlmQualityVerdictInput<'_>,
    since: &LlmQualityMeasure,
    since_window_words: &str,
    latency_clause: &str,
    is_over: bool,
) -> FixProductionVerdict {
    let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
    let quality_guardrail = assess_cost_fix_quality_guardrail(input.baseline, since);
    if quality_guardrail.has_regression {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "Answer-quality guardrail failed for {} {since_window_words}: {}.",
                input.target_label,
                quality_guardrail.reason.as_deref().unwrap_or_default(),
            ),
        ));
    }
    let Some(metric_pair) = select_cost_metric_pair(input.baseline, since, input.regression_driver)
    else {
        if is_over {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                format!(
                    "Post-deploy cost and token metrics for {} were unavailable {since_window_words}, so cost reduction cannot be verified.",
                    input.target_label,
                ),
            ));
        }
        return watching_verdict(
            input.deploy_label,
            input.target_label,
            "waiting for post-deploy cost and token metrics to populate.",
        );
    };

    let drop_ratio = if metric_pair.baseline_value > 0.0 {
        (metric_pair.baseline_value - metric_pair.after_value) / metric_pair.baseline_value
    } else {
        0.0
    };
    let before_str = (metric_pair.format)(metric_pair.baseline_value);
    let after_str = (metric_pair.format)(metric_pair.after_value);
    let target_pct = (thresholds.min_cost_or_tokens_relative_drop * 100.0).round() as i64;

    if drop_ratio >= thresholds.min_cost_or_tokens_relative_drop {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!(
                "{} for {} fell from {before_str} to {after_str} (-{}%) {since_window_words} ({} calls){latency_clause}.",
                capitalize(metric_pair.label),
                input.target_label,
                (drop_ratio * 100.0).round() as i64,
                format_count(since.call_count as f64),
            ),
        ));
    }
    if metric_pair.after_value >= metric_pair.baseline_value {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            format!(
                "{} for {} is {after_str} {since_window_words} ({} calls), vs {before_str} before merge, so cost/tokens did not drop.",
                capitalize(metric_pair.label),
                input.target_label,
                format_count(since.call_count as f64),
            ),
        ));
    }
    if is_over {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "{} for {} fell from {before_str} to {after_str} (-{}%) {since_window_words}: below the {target_pct}% verification threshold.",
                capitalize(metric_pair.label),
                input.target_label,
                (drop_ratio * 100.0).round() as i64,
            ),
        ));
    }
    watching_verdict(
        input.deploy_label,
        input.target_label,
        &format!(
            "{} moved from {before_str} to {after_str}, not yet at the {target_pct}% reduction target.",
            metric_pair.label,
        ),
    )
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn deployed_and_now(hours_since_grace: i64) -> (DateTime<Utc>, DateTime<Utc>) {
        let deployed = DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default();
        let now = deployed
            + Duration::minutes(LLM_QUALITY_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::hours(hours_since_grace);
        (deployed, now)
    }

    #[test]
    fn describes_targets_as_node_does() {
        assert_eq!(
            describe_llm_quality_target(LlmQualityTargetLabel {
                service_name: Some("support-bot"),
                model: Some("gpt-4o"),
                operation_name: Some("chat"),
                ..Default::default()
            }),
            "\"chat / gpt-4o\" in \"support-bot\""
        );
        assert_eq!(
            describe_llm_quality_target(LlmQualityTargetLabel {
                service_name: Some("agent-api"),
                agent_name: Some("triage"),
                looped_tool_name: Some("search_docs"),
                ..Default::default()
            }),
            "\"tool search_docs / agent triage\" in \"agent-api\""
        );
        assert_eq!(
            describe_llm_quality_target(LlmQualityTargetLabel::default()),
            "the targeted LLM calls"
        );
    }

    #[test]
    fn bad_answer_rate_verifies_regresses_and_checks_latency_guardrail() {
        let (deployed_at, now) = deployed_and_now(26);
        let baseline = LlmQualityMeasure {
            call_count: 100,
            bad_answer_count: Some(20),
            bad_answer_rate_percent: Some(20.0),
            p99_latency_ms: Some(800.0),
            latency_span_count: Some(100),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_baseline(
                LlmQualityFixKind::BadAnswerRate,
                &baseline,
                "\"chat\"",
                None,
                None,
            ),
            None
        );

        let clean_after = LlmQualityMeasure {
            call_count: 80,
            bad_answer_count: Some(4),
            bad_answer_rate_percent: Some(5.0),
            p99_latency_ms: Some(850.0),
            latency_span_count: Some(80),
            ..Default::default()
        };
        let verified = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&clean_after),
            deploy_label: "version 2.1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(verified.status, FixProductionStatus::Verified);
        assert!(verified.summary.contains("fell from 20% to 5%"));
        assert!(verified.summary.contains("within latency guardrail"));

        // Latency regression (>= 1.25x AND >= +250ms) overrides Verified!
        let slow_after = LlmQualityMeasure {
            p99_latency_ms: Some(1200.0),
            ..clean_after.clone()
        };
        let latency_regressed = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&slow_after),
            deploy_label: "version 2.1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(latency_regressed.status, FixProductionStatus::Regressed);
        assert!(latency_regressed
            .summary
            .starts_with("Latency guardrail failed"));
    }

    #[test]
    fn tool_loop_verifies_and_regresses_for_repeated_calls_and_turns() {
        let (deployed_at, now) = deployed_and_now(30);
        let baseline = LlmQualityMeasure {
            call_count: 150,
            conversation_count: Some(20),
            looped_conversation_count: Some(6),
            tool_loop_rate_percent: Some(30.0),
            avg_turns_per_conversation: Some(10.0),
            ..Default::default()
        };
        let improved = LlmQualityMeasure {
            call_count: 80,
            conversation_count: Some(20),
            looped_conversation_count: Some(1),
            tool_loop_rate_percent: Some(5.0),
            avg_turns_per_conversation: Some(6.0),
            ..Default::default()
        };
        let verified = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::ToolLoop,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&improved),
            deploy_label: "version 3.0.0",
            target_label: "\"agent triage\"",
            tool_loop_mode: Some("both"),
            regression_driver: None,
        });
        assert_eq!(verified.status, FixProductionStatus::Verified);
        assert!(verified
            .summary
            .contains("tool-loop rate fell from 30% to 5% and avg turns fell from 10 to 6"));

        let worse_turns = LlmQualityMeasure {
            avg_turns_per_conversation: Some(12.0),
            ..improved
        };
        let regressed = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::ToolLoop,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&worse_turns),
            deploy_label: "version 3.0.0",
            target_label: "\"agent triage\"",
            tool_loop_mode: Some("both"),
            regression_driver: None,
        });
        assert_eq!(regressed.status, FixProductionStatus::Regressed);
        assert!(regressed
            .summary
            .contains("avg turns stayed at 12 vs 10 baseline"));
    }

    #[test]
    fn cost_regression_enforces_answer_quality_guardrail_and_verifies_savings() {
        let (deployed_at, now) = deployed_and_now(26);
        let baseline = LlmQualityMeasure {
            call_count: 50,
            avg_cost_per_call_usd: Some(0.04),
            bad_answer_rate_percent: Some(2.0),
            ..Default::default()
        };
        let cheap_but_broken = LlmQualityMeasure {
            call_count: 50,
            avg_cost_per_call_usd: Some(0.01),
            bad_answer_rate_percent: Some(12.0),
            ..Default::default()
        };
        let quality_failed = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::CostRegression,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&cheap_but_broken),
            deploy_label: "version 1.4.0",
            target_label: "\"gpt-4o\"",
            tool_loop_mode: None,
            regression_driver: Some("cost_per_call"),
        });
        assert_eq!(quality_failed.status, FixProductionStatus::Regressed);
        assert!(quality_failed
            .summary
            .starts_with("Answer-quality guardrail failed"));

        let cheap_and_good = LlmQualityMeasure {
            bad_answer_rate_percent: Some(2.5),
            ..cheap_but_broken
        };
        let verified = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::CostRegression,
            deployed_at,
            now,
            baseline: &baseline,
            since_deploy: Some(&cheap_and_good),
            deploy_label: "version 1.4.0",
            target_label: "\"gpt-4o\"",
            tool_loop_mode: None,
            regression_driver: Some("cost_per_call"),
        });
        assert_eq!(verified.status, FixProductionStatus::Verified);
        assert!(verified
            .summary
            .contains("Avg cost per call for \"gpt-4o\" fell from $0.0400 to $0.0100 (-75%)"));
    }

    #[test]
    fn covers_formatters_target_labels_and_kind_strings() {
        assert_eq!(LlmQualityFixKind::BadAnswerRate.as_str(), "BadAnswerRate");
        assert_eq!(LlmQualityFixKind::ToolLoop.as_str(), "ToolLoop");
        assert_eq!(LlmQualityFixKind::CostRegression.as_str(), "CostRegression");

        assert_eq!(format_one_decimal(-0.0), "0");
        assert_eq!(format_one_decimal(12.34), "12.3");
        assert_eq!(format_percent(f64::NAN), "0%");
        assert_eq!(format_percent(3.45), "3.5%");
        assert_eq!(format_usd(f64::NAN), "$0.00");
        assert_eq!(format_usd(-1.0), "$0.00");
        assert_eq!(format_usd(1.5), "$1.50");
        assert_eq!(format_usd(0.025), "$0.0250");
        assert_eq!(format_usd(0.00123), "$0.00123");
        assert_eq!(format_turns(f64::NAN), "0");
        assert_eq!(format_turns(0.0), "0");
        assert_eq!(format_turns(4.25), "4.3");
        assert_eq!(format_tokens(f64::NAN), "0");
        assert_eq!(format_tokens(0.0), "0");
        assert_eq!(format_tokens(1500.4), "1,500");

        // Resolve rates from counts when percentages are absent and guard zero denominators.
        assert_eq!(
            resolve_bad_answer_rate_percent(&LlmQualityMeasure {
                call_count: 40,
                bad_answer_count: Some(10),
                ..Default::default()
            }),
            25.0
        );
        assert_eq!(
            resolve_bad_answer_rate_percent(&LlmQualityMeasure::default()),
            0.0
        );
        assert_eq!(
            resolve_tool_loop_rate_percent(&LlmQualityMeasure {
                conversation_count: Some(20),
                looped_conversation_count: Some(5),
                ..Default::default()
            }),
            25.0
        );
        assert_eq!(
            resolve_tool_loop_rate_percent(&LlmQualityMeasure::default()),
            0.0
        );

        // Target labels: parts without service, and service without parts.
        assert_eq!(
            describe_llm_quality_target(LlmQualityTargetLabel {
                model: Some("claude-3-5-sonnet"),
                ..Default::default()
            }),
            "\"claude-3-5-sonnet\""
        );
        assert_eq!(
            describe_llm_quality_target(LlmQualityTargetLabel {
                service_name: Some("billing-llm"),
                ..Default::default()
            }),
            "LLM calls in \"billing-llm\""
        );
    }

    #[test]
    fn guardrails_ignore_missing_non_finite_or_undersampled_data() {
        let missing = LlmQualityMeasure {
            call_count: 50,
            ..Default::default()
        };
        assert!(!assess_llm_latency_guardrail(&missing, &missing).has_regression);
        assert!(!assess_cost_fix_quality_guardrail(&missing, &missing).has_regression);

        let low_spans = LlmQualityMeasure {
            call_count: 5,
            p99_latency_ms: Some(1000.0),
            latency_span_count: Some(5),
            ..Default::default()
        };
        let high_after = LlmQualityMeasure {
            call_count: 50,
            p99_latency_ms: Some(5000.0),
            latency_span_count: Some(50),
            ..Default::default()
        };
        assert!(!assess_llm_latency_guardrail(&low_spans, &high_after).has_regression);

        let zero_base = LlmQualityMeasure {
            call_count: 50,
            p99_latency_ms: Some(0.0),
            latency_span_count: Some(50),
            ..Default::default()
        };
        assert!(!assess_llm_latency_guardrail(&zero_base, &high_after).has_regression);

        // Ratio >= 1.25x but increase < 250ms stays within guardrail and carries detail.
        let fast_base = LlmQualityMeasure {
            call_count: 50,
            p99_latency_ms: Some(400.0),
            latency_span_count: Some(50),
            ..Default::default()
        };
        let fast_after = LlmQualityMeasure {
            call_count: 50,
            p99_latency_ms: Some(600.0),
            latency_span_count: Some(50),
            ..Default::default()
        };
        let assessed = assess_llm_latency_guardrail(&fast_base, &fast_after);
        assert!(!assessed.has_regression);
        assert!(assessed
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("LLM p99 latency")));
    }

    #[test]
    fn decides_all_thin_and_zero_baseline_cases() {
        // BadAnswerRate: thin calls and 0% bad answers.
        let thin_calls = LlmQualityMeasure {
            call_count: 5,
            bad_answer_rate_percent: Some(50.0),
            ..Default::default()
        };
        let v = decide_llm_quality_baseline(
            LlmQualityFixKind::BadAnswerRate,
            &thin_calls,
            "\"chat\"",
            None,
            None,
        );
        assert_eq!(
            v.as_ref().map(|v| v.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert!(v.is_some_and(|v| v.summary.contains("too few to measure bad-answer rate")));

        let zero_bad = LlmQualityMeasure {
            call_count: 30,
            bad_answer_rate_percent: Some(0.0),
            ..Default::default()
        };
        let v = decide_llm_quality_baseline(
            LlmQualityFixKind::BadAnswerRate,
            &zero_bad,
            "\"chat\"",
            None,
            None,
        );
        assert!(v.is_some_and(|v| v.summary.contains("0% bad answers")));

        // ToolLoop: thin convs, repeated_tool_call=0%, turns_spike=0, both=0, valid.
        let thin_convs = LlmQualityMeasure {
            conversation_count: Some(3),
            tool_loop_rate_percent: Some(50.0),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::ToolLoop,
            &thin_convs,
            "\"agent\"",
            None,
            None,
        )
        .is_some_and(|v| v.summary.contains("too few to measure tool-loop rate")));

        let zero_loop = LlmQualityMeasure {
            conversation_count: Some(15),
            tool_loop_rate_percent: Some(0.0),
            avg_turns_per_conversation: Some(0.0),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::ToolLoop,
            &zero_loop,
            "\"agent\"",
            Some("repeated_tool_call"),
            None,
        )
        .is_some_and(|v| v.summary.contains("0% looped conversations")));
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::ToolLoop,
            &zero_loop,
            "\"agent\"",
            Some("turns_spike"),
            None,
        )
        .is_some_and(|v| v.summary.contains("no baseline turns-per-conversation")));
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::ToolLoop,
            &zero_loop,
            "\"agent\"",
            Some("both"),
            None,
        )
        .is_some_and(|v| v
            .summary
            .contains("no baseline tool-loop or turn-count signal")));

        let valid_loop = LlmQualityMeasure {
            conversation_count: Some(15),
            tool_loop_rate_percent: Some(25.0),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::ToolLoop,
            &valid_loop,
            "\"agent\"",
            Some("repeated_tool_call"),
            None,
        )
        .is_none());

        // CostRegression: conversation driver passes even with <20 calls, thin calls fails, missing signal fails, valid passes.
        let conv_cost = LlmQualityMeasure {
            call_count: 5,
            conversation_count: Some(12),
            avg_cost_per_conversation_usd: Some(0.15),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::CostRegression,
            &conv_cost,
            "\"bot\"",
            None,
            Some("cost_per_conversation"),
        )
        .is_none());

        let thin_cost = LlmQualityMeasure {
            call_count: 5,
            avg_cost_per_call_usd: Some(0.05),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::CostRegression,
            &thin_cost,
            "\"bot\"",
            None,
            Some("cost_per_call"),
        )
        .is_some_and(|v| v
            .summary
            .contains("too few to measure cost or tokens per call")));

        let no_cost_signal = LlmQualityMeasure {
            call_count: 40,
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::CostRegression,
            &no_cost_signal,
            "\"bot\"",
            None,
            None,
        )
        .is_some_and(|v| v.summary.contains("no baseline cost or token usage")));

        let valid_tokens_only = LlmQualityMeasure {
            call_count: 40,
            avg_tokens_per_call: Some(1200.0),
            ..Default::default()
        };
        assert!(decide_llm_quality_baseline(
            LlmQualityFixKind::CostRegression,
            &valid_tokens_only,
            "\"bot\"",
            None,
            Some("tokens_per_call"),
        )
        .is_none());
    }

    #[test]
    fn covers_watching_unverifiable_regressed_and_cost_metric_pair_branches() {
        let (deployed_at, early_now) = deployed_and_now(6);
        let (_, mid_now) = deployed_and_now(30);
        let (_, over_now) = deployed_and_now(7 * 24 + 2);

        let base_bad = LlmQualityMeasure {
            call_count: 100,
            bad_answer_rate_percent: Some(20.0),
            ..Default::default()
        };
        // Less than 24h watched -> Watching.
        let v = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now: early_now,
            baseline: &base_bad,
            since_deploy: Some(&base_bad),
            deploy_label: "v1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(v.status, FixProductionStatus::Watching);

        // Thin post-deploy calls: Watching before 7d, Unverifiable after 7d.
        let thin_after = LlmQualityMeasure {
            call_count: 5,
            bad_answer_rate_percent: Some(5.0),
            ..Default::default()
        };
        let v_mid = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now: mid_now,
            baseline: &base_bad,
            since_deploy: Some(&thin_after),
            deploy_label: "v1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(v_mid.status, FixProductionStatus::Watching);
        let v_over = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now: over_now,
            baseline: &base_bad,
            since_deploy: Some(&thin_after),
            deploy_label: "v1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(v_over.status, FixProductionStatus::Unverifiable);
        assert!(v_over.summary.contains("too few to verify improvement"));

        // BadAnswerRate: Regressed (after >= before), slight drop Watching vs over Unverifiable, near-zero Verified.
        let worse_bad = LlmQualityMeasure {
            call_count: 50,
            bad_answer_rate_percent: Some(22.0),
            ..Default::default()
        };
        let v = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::BadAnswerRate,
            deployed_at,
            now: mid_now,
            baseline: &base_bad,
            since_deploy: Some(&worse_bad),
            deploy_label: "v1.0",
            target_label: "\"chat\"",
            tool_loop_mode: None,
            regression_driver: None,
        });
        assert_eq!(v.status, FixProductionStatus::Regressed);

        let slight_bad = LlmQualityMeasure {
            call_count: 50,
            bad_answer_rate_percent: Some(18.0),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::BadAnswerRate,
                deployed_at,
                now: mid_now,
                baseline: &base_bad,
                since_deploy: Some(&slight_bad),
                deploy_label: "v1.0",
                target_label: "\"chat\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::BadAnswerRate,
                deployed_at,
                now: over_now,
                baseline: &base_bad,
                since_deploy: Some(&slight_bad),
                deploy_label: "v1.0",
                target_label: "\"chat\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Unverifiable
        );

        let low_base = LlmQualityMeasure {
            call_count: 100,
            bad_answer_rate_percent: Some(2.0),
            ..Default::default()
        };
        let near_zero_after = LlmQualityMeasure {
            call_count: 100,
            bad_answer_rate_percent: Some(0.5),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::BadAnswerRate,
                deployed_at,
                now: mid_now,
                baseline: &low_base,
                since_deploy: Some(&near_zero_after),
                deploy_label: "v1.0",
                target_label: "\"chat\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Verified
        );

        // ToolLoop: thin convs Watching vs over Unverifiable, slight drop Watching vs over Unverifiable, loop regressed.
        let base_loop = LlmQualityMeasure {
            call_count: 100,
            conversation_count: Some(20),
            tool_loop_rate_percent: Some(30.0),
            avg_turns_per_conversation: Some(10.0),
            ..Default::default()
        };
        let thin_conv_after = LlmQualityMeasure {
            call_count: 20,
            conversation_count: Some(4),
            tool_loop_rate_percent: Some(0.0),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::ToolLoop,
                deployed_at,
                now: mid_now,
                baseline: &base_loop,
                since_deploy: Some(&thin_conv_after),
                deploy_label: "v2.0",
                target_label: "\"agent\"",
                tool_loop_mode: Some("repeated_tool_call"),
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::ToolLoop,
                deployed_at,
                now: over_now,
                baseline: &base_loop,
                since_deploy: Some(&thin_conv_after),
                deploy_label: "v2.0",
                target_label: "\"agent\"",
                tool_loop_mode: Some("repeated_tool_call"),
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Unverifiable
        );

        let slight_loop = LlmQualityMeasure {
            call_count: 80,
            conversation_count: Some(20),
            tool_loop_rate_percent: Some(24.0),
            avg_turns_per_conversation: Some(9.0),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::ToolLoop,
                deployed_at,
                now: mid_now,
                baseline: &base_loop,
                since_deploy: Some(&slight_loop),
                deploy_label: "v2.0",
                target_label: "\"agent\"",
                tool_loop_mode: Some("both"),
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::ToolLoop,
                deployed_at,
                now: over_now,
                baseline: &base_loop,
                since_deploy: Some(&slight_loop),
                deploy_label: "v2.0",
                target_label: "\"agent\"",
                tool_loop_mode: Some("both"),
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Unverifiable
        );
        let worse_loop = LlmQualityMeasure {
            call_count: 80,
            conversation_count: Some(20),
            tool_loop_rate_percent: Some(35.0),
            avg_turns_per_conversation: Some(6.0),
            ..Default::default()
        };
        let v_reg = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::ToolLoop,
            deployed_at,
            now: mid_now,
            baseline: &base_loop,
            since_deploy: Some(&worse_loop),
            deploy_label: "v2.0",
            target_label: "\"agent\"",
            tool_loop_mode: Some("repeated_tool_call"),
            regression_driver: None,
        });
        assert_eq!(v_reg.status, FixProductionStatus::Regressed);
        assert!(v_reg.summary.contains("tool-loop rate stayed at 35%"));

        // CostRegression: all select_cost_metric_pair drivers + unavailable / regressed / slight Watching vs Unverifiable.
        let conv_base = LlmQualityMeasure {
            call_count: 10,
            conversation_count: Some(15),
            avg_cost_per_conversation_usd: Some(0.50),
            avg_tokens_per_conversation: Some(8000.0),
            avg_tokens_per_call: Some(1000.0),
            ..Default::default()
        };
        let conv_after = LlmQualityMeasure {
            call_count: 10,
            conversation_count: Some(15),
            avg_cost_per_conversation_usd: Some(0.25),
            avg_tokens_per_conversation: Some(4000.0),
            avg_tokens_per_call: Some(500.0),
            ..Default::default()
        };
        let v_cost_conv = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::CostRegression,
            deployed_at,
            now: mid_now,
            baseline: &conv_base,
            since_deploy: Some(&conv_after),
            deploy_label: "v3.0",
            target_label: "\"bot\"",
            tool_loop_mode: None,
            regression_driver: Some("cost_per_conversation"),
        });
        assert_eq!(v_cost_conv.status, FixProductionStatus::Verified);
        assert!(v_cost_conv.summary.contains("Avg cost per conversation"));

        let v_tok_conv = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: LlmQualityFixKind::CostRegression,
            deployed_at,
            now: mid_now,
            baseline: &conv_base,
            since_deploy: Some(&conv_after),
            deploy_label: "v3.0",
            target_label: "\"bot\"",
            tool_loop_mode: None,
            regression_driver: Some("tokens_per_conversation"),
        });
        assert_eq!(v_tok_conv.status, FixProductionStatus::Verified);
        assert!(v_tok_conv.summary.contains("Avg tokens per conversation"));

        let call_base = LlmQualityMeasure {
            call_count: 50,
            avg_tokens_per_call: Some(1000.0),
            ..Default::default()
        };
        let call_after_tok = LlmQualityMeasure {
            call_count: 50,
            avg_tokens_per_call: Some(600.0),
            ..Default::default()
        };
        // Explicit tokens_per_call driver AND fallback to tokens_per_call when cost is absent.
        for driver in [Some("tokens_per_call"), None] {
            let v = decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: mid_now,
                baseline: &call_base,
                since_deploy: Some(&call_after_tok),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: driver,
            });
            assert_eq!(v.status, FixProductionStatus::Verified);
            assert!(v.summary.contains("Avg tokens per call"));
        }

        // Unavailable post-deploy metric: Watching vs over Unverifiable.
        let no_cost_after = LlmQualityMeasure {
            call_count: 50,
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: mid_now,
                baseline: &call_base,
                since_deploy: Some(&no_cost_after),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: over_now,
                baseline: &call_base,
                since_deploy: Some(&no_cost_after),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Unverifiable
        );

        // Cost regressed (after >= baseline) and slight drop Watching vs over Unverifiable.
        let worse_tok = LlmQualityMeasure {
            call_count: 50,
            avg_tokens_per_call: Some(1200.0),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: mid_now,
                baseline: &call_base,
                since_deploy: Some(&worse_tok),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Regressed
        );
        let slight_tok = LlmQualityMeasure {
            call_count: 50,
            avg_tokens_per_call: Some(920.0),
            ..Default::default()
        };
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: mid_now,
                baseline: &call_base,
                since_deploy: Some(&slight_tok),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide_llm_quality_verdict(LlmQualityVerdictInput {
                kind: LlmQualityFixKind::CostRegression,
                deployed_at,
                now: over_now,
                baseline: &call_base,
                since_deploy: Some(&slight_tok),
                deploy_label: "v3.0",
                target_label: "\"bot\"",
                tool_loop_mode: None,
                regression_driver: None,
            })
            .status,
            FixProductionStatus::Unverifiable
        );
    }
}
