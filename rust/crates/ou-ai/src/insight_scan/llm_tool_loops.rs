//! AI Insights' runaway AI agents (Node's `LlmToolLoopDetector`), by two signals:
//!
//! 1. A tool called the same way again and again in one conversation: four times in a row, or
//!    four times in all when its arguments were recorded (an alternating retry loop). The
//!    arguments are hashed inside ClickHouse (`cityHash64`): they never leave it, and no
//!    insight holds them.
//! 2. An agent whose conversations take twice as many turns as its own 24 hours before, and
//!    eight or more on average, over enough conversations to believe it.
//!
//! A loop and a turns spike of one service's agent are one finding. Nothing of a prompt, an
//! answer, a tool's arguments, a conversation's title or id, or a person is read or kept.
//! Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, Statement};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::llm_calls::{
    compare_ascii, excluded_service_ids, first_attribute_sql, is_valid_uuid,
    normalize_fingerprint_part, push_service_filter, query_settings, read_service_names,
    read_string_value, round_to, sanitize_label, sanitize_trace_id, to_non_negative_float,
    to_non_negative_int, CONVERSATION_KEY_SQL, IS_ANSWER_SQL, MAX_LABEL_LENGTH, MODEL_SQL,
};
use super::{
    clickhouse_time, restricted_service_ids, to_fixed, DetectorContext, InsightCandidate,
    InsightDetector, LLM_TOOL_LOOP, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The window loops are looked for in (`LLM_TOOL_LOOP_RECENT_WINDOW_HOURS`).
pub const LLM_TOOL_LOOP_RECENT_WINDOW_HOURS: i64 = 1;
/// The turns' baseline: the 24 hours before it (`LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS`).
pub const LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS: i64 = 24;
/// The same call this many times is a loop (`LLM_TOOL_LOOP_MIN_REPEATED_CALLS`).
pub const LLM_TOOL_LOOP_MIN_REPEATED_CALLS: u64 = 4;
/// The turns' multiple of their baseline that is a spike
/// (`LLM_TOOL_LOOP_MIN_TURNS_SPIKE_MULTIPLIER`).
pub const LLM_TOOL_LOOP_MIN_TURNS_SPIKE_MULTIPLIER: f64 = 2.0;
/// The fewest turns a conversation takes on average in a spike
/// (`LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS`).
pub const LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS: f64 = 8.0;
/// The fewest conversations in the window (`LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS`).
pub const LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS: u64 = 5;
/// The fewest conversations in the baseline (`LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS`).
pub const LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS: u64 = 10;
/// A loop this long is High (`LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS`).
pub const LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS: u64 = 8;
/// A loop in this many conversations is High (`LLM_TOOL_LOOP_HIGH_SEVERITY_CONVERSATIONS`).
pub const LLM_TOOL_LOOP_HIGH_SEVERITY_CONVERSATIONS: u64 = 5;
/// Turns four times their baseline are High (`LLM_TOOL_LOOP_HIGH_SEVERITY_TURNS_MULTIPLIER`).
pub const LLM_TOOL_LOOP_HIGH_SEVERITY_TURNS_MULTIPLIER: f64 = 4.0;
/// Sixteen turns on average are High (`LLM_TOOL_LOOP_HIGH_SEVERITY_AVG_TURNS`).
pub const LLM_TOOL_LOOP_HIGH_SEVERITY_AVG_TURNS: f64 = 16.0;
/// The most insights a scan files (`LLM_TOOL_LOOP_MAX_INSIGHTS`).
pub const LLM_TOOL_LOOP_MAX_INSIGHTS: usize = 5;
/// The most conversations, or agents, read (`LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS`).
pub const LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS: u32 = 500;
/// The most tool calls read of one conversation (`LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION`).
pub const LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION: u32 = 200;
/// The most looped tools an insight names (`LLM_TOOL_LOOP_MAX_TOP_TOOLS`).
pub const LLM_TOOL_LOOP_MAX_TOP_TOOLS: usize = 5;

/// Where a tool call's arguments are recorded (`LlmToolCallArgumentsAttributeKeys`), the first
/// that holds them.
const TOOL_CALL_ARGUMENTS_ATTRIBUTE_KEYS: [&str; 3] = [
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];

/// The tool a call ran: its `gen_ai.tool.name`, else the span's name.
const TOOL_NAME_SQL: &str = "if(ifNull(llmToolName, '') != '', llmToolName, ifNull(name, ''))";

/// One tool call of a conversation (`LlmToolCallObservation`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolCallObservation {
    pub tool_name: String,
    /// A digest of the tool and its arguments, never the arguments.
    pub signature_hash: Option<String>,
    /// Whether the arguments were recorded and are in the digest.
    pub has_arguments: bool,
    pub start_time_unix_nano: f64,
}

/// One conversation's tool calls in the window (`LlmConversationToolSequenceRow`). The
/// conversation's key groups and counts in memory only: no insight holds it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversationToolSequenceRow {
    pub service_id: String,
    pub conversation_key: String,
    pub agent_name: String,
    pub model: String,
    pub provider: String,
    pub sample_trace_id: String,
    pub calls: Vec<ToolCallObservation>,
}

/// One service's agent's turns per conversation in both windows (`LlmServiceTurnsRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceTurnsRow {
    pub service_id: String,
    pub agent_name: String,
    pub model: String,
    pub provider: String,
    pub recent_conversation_count: u64,
    pub recent_avg_turns: f64,
    pub recent_max_turns: u64,
    pub baseline_conversation_count: u64,
    pub baseline_avg_turns: f64,
    pub sample_trace_id: String,
}

/// A tool a conversation looped on (`ConversationToolLoopMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationToolLoopMatch {
    pub tool_name: String,
    pub signature_hash: Option<String>,
    pub has_arguments: bool,
    pub max_consecutive_repeats: u64,
    pub total_repeats: u64,
}

/// `LlmTurnsSpikeDecision`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnsSpikeDecision {
    pub is_spike: bool,
    pub turns_multiplier: f64,
    pub recent_avg_turns: f64,
    pub baseline_avg_turns: f64,
}

/// A looped tool across a service's agent's conversations (`LlmLoopedToolEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopedTool {
    pub tool_name: String,
    pub signature_hash: Option<String>,
    pub max_consecutive_repeats: u64,
    pub max_repeated_calls_in_conversation: u64,
    pub affected_conversation_count: u64,
    pub total_loop_tool_calls: u64,
}

/// What found a finding (`detectionMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionMode {
    RepeatedToolCall,
    TurnsSpike,
    Both,
}

impl DetectionMode {
    /// As the evidence names it.
    pub fn as_str(self) -> &'static str {
        match self {
            DetectionMode::RepeatedToolCall => "repeated_tool_call",
            DetectionMode::TurnsSpike => "turns_spike",
            DetectionMode::Both => "both",
        }
    }

    /// The order findings are filed in: both signals, then a loop, then turns (`modeRank`).
    fn rank(self) -> u8 {
        match self {
            DetectionMode::Both => 0,
            DetectionMode::RepeatedToolCall => 1,
            DetectionMode::TurnsSpike => 2,
        }
    }
}

/// One service's agent that ran away (`LlmToolLoopFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolLoopFinding {
    pub service_id: String,
    pub agent_name: String,
    pub model: String,
    pub provider: String,
    pub detection_mode: DetectionMode,
    pub primary_tool: Option<LoopedTool>,
    pub top_looped_tools: Vec<LoopedTool>,
    pub turns_row: Option<ServiceTurnsRow>,
    pub turns_decision: Option<TurnsSpikeDecision>,
    pub sample_trace_id: Option<String>,
    pub severity: &'static str,
}

/// The detector's tuning: above 1, or none (`normalizeSensitivity`).
fn normalize_sensitivity(value: f64) -> f64 {
    if value.is_finite() && value > 1.0 {
        value
    } else {
        1.0
    }
}

fn label(value: &str) -> String {
    sanitize_label(value, MAX_LABEL_LENGTH)
}

/// `hashToolCallSignature`: an irreversible digest of a tool call - its tool, lower case, and
/// its arguments, white space collapsed - that never holds any of the arguments.
pub fn hash_tool_call_signature(tool_name: &str, raw_arguments: &str) -> String {
    let normalized_tool = js::trim(tool_name).to_lowercase();
    let normalized_arguments = raw_arguments
        .split(crate::llm::is_js_white_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let digest = Sha256::digest(format!("{normalized_tool}\u{0}{normalized_arguments}"));
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sig:{}", &hex[..16])
}

/// `sanitizeSignatureHash`: a digest as `sig:` and at most 16 hex digits, or none.
pub fn sanitize_signature_hash(raw: Option<&str>) -> Option<String> {
    let trimmed = js::trim(raw?).to_lowercase();
    let stripped = trimmed.strip_prefix("sig:").unwrap_or(&trimmed);
    let is_hex = (8..=64).contains(&stripped.len())
        && stripped
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    is_hex.then(|| format!("sig:{}", &stripped[..stripped.len().min(16)]))
}

/// `buildFingerprint`: one insight per service's agent and looped tool, or its turns spike.
pub fn tool_loop_fingerprint(
    service_id: &str,
    agent_name: &str,
    tool_name: Option<&str>,
) -> String {
    let service = js::trim(service_id).to_lowercase();
    let agent = normalize_fingerprint_part(agent_name, "default");
    match tool_name.filter(|tool| !js::trim(tool).is_empty()) {
        Some(tool) => format!(
            "llm-tool-loop:{service}:{agent}:tool:{}",
            normalize_fingerprint_part(tool, "default")
        ),
        None => format!("llm-tool-loop:{service}:{agent}:turns-spike"),
    }
}

/// `getEffectiveMinRepeats`: four calls, times the detector's tuning, rounded up.
pub fn effective_min_repeats(sensitivity_multiplier: f64) -> u64 {
    (LLM_TOOL_LOOP_MIN_REPEATED_CALLS as f64 * normalize_sensitivity(sensitivity_multiplier)).ceil()
        as u64
}

/// `analyzeConversationToolSequence`: the tools one conversation looped on. The calls are put
/// in time order (ties as they came); a tool called the same way `min_repeats` times in a row
/// loops, and so does one called the same way `min_repeats` times in all when its arguments
/// were recorded - without them, ordinary interleaved use of a tool is no loop. The longest
/// streak first, then the most calls, then by name.
pub fn analyze_conversation_tool_sequence(
    calls: &[ToolCallObservation],
    min_repeats: u64,
) -> Vec<ConversationToolLoopMatch> {
    let min_repeats = min_repeats.max(2);
    if (calls.len() as u64) < min_repeats {
        return Vec::new();
    }
    struct Indexed {
        index: usize,
        tool_name: String,
        signature_hash: Option<String>,
        has_arguments: bool,
        start: f64,
        key: String,
    }
    let mut indexed: Vec<Indexed> = calls
        .iter()
        .enumerate()
        .filter_map(|(index, call)| {
            let tool_name = label(&call.tool_name);
            if tool_name.is_empty() {
                return None;
            }
            let signature_hash = sanitize_signature_hash(call.signature_hash.as_deref());
            let has_arguments = call.has_arguments && signature_hash.is_some();
            let key = format!(
                "{}\u{0}{}",
                tool_name.to_lowercase(),
                if has_arguments {
                    signature_hash.as_deref().unwrap_or_default()
                } else {
                    ""
                }
            );
            let start = if call.start_time_unix_nano.is_finite() && call.start_time_unix_nano > 0.0
            {
                call.start_time_unix_nano
            } else {
                0.0
            };
            Some(Indexed {
                index,
                tool_name,
                signature_hash: has_arguments.then_some(signature_hash).flatten(),
                has_arguments,
                start,
                key,
            })
        })
        .collect();
    if (indexed.len() as u64) < min_repeats {
        return Vec::new();
    }
    indexed.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.index.cmp(&b.index)));

    // Each way a tool was called, as first met.
    let mut order: Vec<String> = Vec::new();
    let mut stats: HashMap<String, ConversationToolLoopMatch> = HashMap::new();
    let mut previous: Option<&str> = None;
    let mut streak = 0;
    for item in &indexed {
        if previous == Some(item.key.as_str()) {
            streak += 1;
        } else {
            previous = Some(item.key.as_str());
            streak = 1;
        }
        match stats.get_mut(&item.key) {
            Some(existing) => {
                existing.total_repeats += 1;
                existing.max_consecutive_repeats = existing.max_consecutive_repeats.max(streak);
            }
            None => {
                order.push(item.key.clone());
                stats.insert(
                    item.key.clone(),
                    ConversationToolLoopMatch {
                        tool_name: item.tool_name.clone(),
                        signature_hash: item.signature_hash.clone(),
                        has_arguments: item.has_arguments,
                        max_consecutive_repeats: streak,
                        total_repeats: 1,
                    },
                );
            }
        }
    }
    let mut matches: Vec<ConversationToolLoopMatch> = order
        .iter()
        .filter_map(|key| stats.remove(key))
        .filter(|stats| {
            stats.max_consecutive_repeats >= min_repeats
                || (stats.has_arguments && stats.total_repeats >= min_repeats)
        })
        .collect();
    matches.sort_by(|a, b| {
        b.max_consecutive_repeats
            .cmp(&a.max_consecutive_repeats)
            .then_with(|| b.total_repeats.cmp(&a.total_repeats))
            .then_with(|| compare_ascii(&a.tool_name.to_lowercase(), &b.tool_name.to_lowercase()))
    });
    matches
}

/// `evaluateTurnsSpike`: a spike when the window has 5 conversations and the baseline 10, and
/// the window's conversations average 8 turns or more, twice the baseline's (times the
/// detector's tuning) or more.
pub fn evaluate_turns_spike(
    recent_conversation_count: u64,
    recent_avg_turns: f64,
    baseline_conversation_count: u64,
    baseline_avg_turns: f64,
    sensitivity_multiplier: f64,
) -> TurnsSpikeDecision {
    let sensitivity = normalize_sensitivity(sensitivity_multiplier);
    let positive = |value: f64| {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    };
    let recent_avg_turns = round_to(positive(recent_avg_turns), 2);
    let baseline_avg_turns = round_to(positive(baseline_avg_turns), 2);
    let turns_multiplier = if baseline_avg_turns > 0.0 {
        round_to(recent_avg_turns / baseline_avg_turns, 2)
    } else {
        0.0
    };
    TurnsSpikeDecision {
        is_spike: recent_conversation_count >= LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS
            && baseline_conversation_count >= LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS
            && baseline_avg_turns > 0.0
            && recent_avg_turns >= LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS
            && turns_multiplier >= LLM_TOOL_LOOP_MIN_TURNS_SPIKE_MULTIPLIER * sensitivity,
        turns_multiplier,
        recent_avg_turns,
        baseline_avg_turns,
    }
}

/// `computeSeverity`: both signals at once, a long or widespread loop, or turns four times their
/// baseline or sixteen on average, are High.
pub fn tool_loop_severity(
    detection_mode: DetectionMode,
    primary_tool: Option<&LoopedTool>,
    turns_decision: Option<&TurnsSpikeDecision>,
) -> &'static str {
    if detection_mode == DetectionMode::Both {
        return SEVERITY_HIGH;
    }
    if primary_tool.is_some_and(|tool| {
        tool.max_consecutive_repeats >= LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS
            || tool.max_repeated_calls_in_conversation >= LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS
            || tool.affected_conversation_count >= LLM_TOOL_LOOP_HIGH_SEVERITY_CONVERSATIONS
    }) {
        return SEVERITY_HIGH;
    }
    if turns_decision.is_some_and(|decision| {
        decision.turns_multiplier >= LLM_TOOL_LOOP_HIGH_SEVERITY_TURNS_MULTIPLIER
            || decision.recent_avg_turns >= LLM_TOOL_LOOP_HIGH_SEVERITY_AVG_TURNS
    }) {
        return SEVERITY_HIGH;
    }
    SEVERITY_MEDIUM
}

/// A looped tool, as the conversations of one scope add up (`ToolAggregate`).
#[derive(Debug, Clone)]
struct ToolAggregate {
    tool_name: String,
    signature_hash: Option<String>,
    max_consecutive_repeats: u64,
    max_repeated_calls_in_conversation: u64,
    conversation_keys: HashSet<String>,
    total_loop_tool_calls: u64,
    sample_trace_id: Option<String>,
    model: String,
    provider: String,
}

/// A service's agent and its looped tools (`ScopeAggregate`).
#[derive(Debug, Clone)]
struct ScopeAggregate {
    service_id: String,
    agent_name: String,
    model: String,
    provider: String,
    tool_order: Vec<String>,
    tools: HashMap<String, ToolAggregate>,
    sample_trace_id: Option<String>,
}

fn first_non_empty(values: [String; 3]) -> String {
    values
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// `evaluateDetectorData`: each service's agent that looped, its turns spike folded in when it
/// had one, then each turns spike alone - of the services a person may read about - the High
/// first, then both signals, a loop, turns; then the most conversations, the most repeats, the
/// biggest multiple, the fingerprint; at most [`LLM_TOOL_LOOP_MAX_INSIGHTS`].
pub fn evaluate_tool_loop_data(
    conversation_rows: &[ConversationToolSequenceRow],
    turns_rows: &[ServiceTurnsRow],
    restricted_service_ids: &HashSet<String>,
    sensitivity_multiplier: f64,
) -> Vec<ToolLoopFinding> {
    let min_repeats = effective_min_repeats(sensitivity_multiplier);
    let is_readable = |service_id: &str| {
        let service = js::trim(service_id).to_lowercase();
        !service.is_empty() && !restricted_service_ids.contains(&service)
    };
    let scope_key_of = |service_id: &str, agent: &str| {
        format!(
            "{}\u{0}{}",
            js::trim(service_id).to_lowercase(),
            agent.to_lowercase()
        )
    };

    let mut scope_order: Vec<String> = Vec::new();
    let mut scopes: HashMap<String, ScopeAggregate> = HashMap::new();
    for row in conversation_rows {
        if !is_readable(&row.service_id) {
            continue;
        }
        let matches = analyze_conversation_tool_sequence(&row.calls, min_repeats);
        if matches.is_empty() {
            continue;
        }
        let safe_agent = label(&row.agent_name);
        let scope_key = scope_key_of(&row.service_id, &safe_agent);
        if let Some(scope) = scopes.get_mut(&scope_key) {
            if scope.model.is_empty() && !row.model.is_empty() {
                scope.model = label(&row.model);
            }
            if scope.provider.is_empty() && !row.provider.is_empty() {
                scope.provider = label(&row.provider);
            }
            if scope.sample_trace_id.is_none() && !row.sample_trace_id.is_empty() {
                scope.sample_trace_id = sanitize_trace_id(&row.sample_trace_id);
            }
        } else {
            scope_order.push(scope_key.clone());
            scopes.insert(
                scope_key.clone(),
                ScopeAggregate {
                    service_id: js::trim(&row.service_id).to_string(),
                    agent_name: safe_agent,
                    model: label(&row.model),
                    provider: label(&row.provider),
                    tool_order: Vec::new(),
                    tools: HashMap::new(),
                    sample_trace_id: sanitize_trace_id(&row.sample_trace_id),
                },
            );
        }
        let Some(scope) = scopes.get_mut(&scope_key) else {
            continue;
        };
        let conversation = if !row.conversation_key.is_empty() {
            row.conversation_key.clone()
        } else if !row.sample_trace_id.is_empty() {
            row.sample_trace_id.clone()
        } else {
            format!("conv-{}", scope.tools.len())
        };
        let trace_id = sanitize_trace_id(&row.sample_trace_id);
        for found in matches {
            let tool_key = found.tool_name.to_lowercase();
            match scope.tools.get_mut(&tool_key) {
                Some(existing) => {
                    if found.max_consecutive_repeats > existing.max_consecutive_repeats {
                        existing.max_consecutive_repeats = found.max_consecutive_repeats;
                        if found.signature_hash.is_some() {
                            existing.signature_hash.clone_from(&found.signature_hash);
                        }
                        if trace_id.is_some() {
                            existing.sample_trace_id.clone_from(&trace_id);
                        }
                    }
                    if found.total_repeats > existing.max_repeated_calls_in_conversation {
                        existing.max_repeated_calls_in_conversation = found.total_repeats;
                        if existing.signature_hash.is_none() && found.signature_hash.is_some() {
                            existing.signature_hash.clone_from(&found.signature_hash);
                        }
                    }
                    existing.conversation_keys.insert(conversation.clone());
                    existing.total_loop_tool_calls += found.total_repeats;
                }
                None => {
                    scope.tool_order.push(tool_key.clone());
                    scope.tools.insert(
                        tool_key,
                        ToolAggregate {
                            tool_name: found.tool_name.clone(),
                            signature_hash: found.signature_hash.clone(),
                            max_consecutive_repeats: found.max_consecutive_repeats,
                            max_repeated_calls_in_conversation: found.total_repeats,
                            conversation_keys: [conversation.clone()].into_iter().collect(),
                            total_loop_tool_calls: found.total_repeats,
                            sample_trace_id: trace_id.clone(),
                            model: label(&row.model),
                            provider: label(&row.provider),
                        },
                    );
                }
            }
        }
    }

    // The turns spikes of each service's agent, the last row of one standing for it.
    let mut turns_order: Vec<String> = Vec::new();
    let mut turns_spikes: HashMap<String, (ServiceTurnsRow, TurnsSpikeDecision)> = HashMap::new();
    for row in turns_rows {
        if !is_readable(&row.service_id) {
            continue;
        }
        let decision = evaluate_turns_spike(
            row.recent_conversation_count,
            row.recent_avg_turns,
            row.baseline_conversation_count,
            row.baseline_avg_turns,
            sensitivity_multiplier,
        );
        if !decision.is_spike {
            continue;
        }
        let scope_key = scope_key_of(&row.service_id, &label(&row.agent_name));
        if !turns_spikes.contains_key(&scope_key) {
            turns_order.push(scope_key.clone());
        }
        turns_spikes.insert(scope_key, (row.clone(), decision));
    }

    let mut findings: Vec<ToolLoopFinding> = Vec::new();
    let mut consumed: HashSet<String> = HashSet::new();
    for scope_key in &scope_order {
        let Some(scope) = scopes.get(scope_key) else {
            continue;
        };
        let mut ranked: Vec<&ToolAggregate> = scope
            .tool_order
            .iter()
            .filter_map(|key| scope.tools.get(key))
            .collect();
        ranked.sort_by(|a, b| {
            b.conversation_keys
                .len()
                .cmp(&a.conversation_keys.len())
                .then_with(|| b.max_consecutive_repeats.cmp(&a.max_consecutive_repeats))
                .then_with(|| {
                    b.max_repeated_calls_in_conversation
                        .cmp(&a.max_repeated_calls_in_conversation)
                })
                .then_with(|| {
                    compare_ascii(&a.tool_name.to_lowercase(), &b.tool_name.to_lowercase())
                })
        });
        let Some(primary) = ranked.first().copied() else {
            continue;
        };
        let top_looped_tools: Vec<LoopedTool> = ranked
            .iter()
            .take(LLM_TOOL_LOOP_MAX_TOP_TOOLS)
            .map(|tool| LoopedTool {
                tool_name: tool.tool_name.clone(),
                signature_hash: tool.signature_hash.clone(),
                max_consecutive_repeats: tool.max_consecutive_repeats,
                max_repeated_calls_in_conversation: tool.max_repeated_calls_in_conversation,
                affected_conversation_count: tool.conversation_keys.len() as u64,
                total_loop_tool_calls: tool.total_loop_tool_calls,
            })
            .collect();
        let primary_tool = top_looped_tools.first().cloned();
        let turns = turns_spikes.get(scope_key);
        if turns.is_some() {
            consumed.insert(scope_key.clone());
        }
        let detection_mode = if turns.is_some() {
            DetectionMode::Both
        } else {
            DetectionMode::RepeatedToolCall
        };
        let turns_row = turns.map(|(row, _)| row.clone());
        let turns_decision = turns.map(|(_, decision)| *decision);
        findings.push(ToolLoopFinding {
            service_id: scope.service_id.clone(),
            agent_name: scope.agent_name.clone(),
            model: first_non_empty([
                primary.model.clone(),
                scope.model.clone(),
                turns_row
                    .as_ref()
                    .map(|row| label(&row.model))
                    .unwrap_or_default(),
            ]),
            provider: first_non_empty([
                primary.provider.clone(),
                scope.provider.clone(),
                turns_row
                    .as_ref()
                    .map(|row| label(&row.provider))
                    .unwrap_or_default(),
            ]),
            detection_mode,
            severity: tool_loop_severity(
                detection_mode,
                primary_tool.as_ref(),
                turns_decision.as_ref(),
            ),
            primary_tool,
            top_looped_tools,
            sample_trace_id: primary
                .sample_trace_id
                .clone()
                .or_else(|| scope.sample_trace_id.clone())
                .or_else(|| {
                    turns_row
                        .as_ref()
                        .and_then(|row| sanitize_trace_id(&row.sample_trace_id))
                }),
            turns_row,
            turns_decision,
        });
    }

    // A turns spike without a loop is a finding of its own.
    for scope_key in &turns_order {
        if consumed.contains(scope_key) {
            continue;
        }
        let Some((row, decision)) = turns_spikes.get(scope_key) else {
            continue;
        };
        findings.push(ToolLoopFinding {
            service_id: js::trim(&row.service_id).to_string(),
            agent_name: label(&row.agent_name),
            model: label(&row.model),
            provider: label(&row.provider),
            detection_mode: DetectionMode::TurnsSpike,
            primary_tool: None,
            top_looped_tools: Vec::new(),
            turns_row: Some(row.clone()),
            turns_decision: Some(*decision),
            sample_trace_id: sanitize_trace_id(&row.sample_trace_id),
            severity: tool_loop_severity(DetectionMode::TurnsSpike, None, Some(decision)),
        });
    }

    let severity_rank = |severity: &str| u8::from(severity != SEVERITY_HIGH);
    let conversations = |finding: &ToolLoopFinding| {
        finding
            .primary_tool
            .as_ref()
            .map(|tool| tool.affected_conversation_count)
            .or_else(|| {
                finding
                    .turns_row
                    .as_ref()
                    .map(|row| row.recent_conversation_count)
            })
            .unwrap_or(0)
    };
    let repeats = |finding: &ToolLoopFinding| {
        finding
            .primary_tool
            .as_ref()
            .map_or(0, |tool| tool.max_repeated_calls_in_conversation)
    };
    let multiplier = |finding: &ToolLoopFinding| {
        finding
            .turns_decision
            .map_or(0.0, |decision| decision.turns_multiplier)
    };
    let fingerprint = |finding: &ToolLoopFinding| {
        tool_loop_fingerprint(
            &finding.service_id,
            &finding.agent_name,
            finding
                .primary_tool
                .as_ref()
                .map(|tool| tool.tool_name.as_str()),
        )
    };
    findings.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| a.detection_mode.rank().cmp(&b.detection_mode.rank()))
            .then_with(|| conversations(b).cmp(&conversations(a)))
            .then_with(|| repeats(b).cmp(&repeats(a)))
            .then_with(|| multiplier(b).total_cmp(&multiplier(a)))
            .then_with(|| compare_ascii(&fingerprint(a), &fingerprint(b)))
    });
    findings.truncate(LLM_TOOL_LOOP_MAX_INSIGHTS);
    findings
}

fn array_of<'a>(raw: &'a Value, key: &str) -> &'a [Value] {
    raw.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `readConversationToolSequenceRow`: a conversation's calls as ClickHouse groups them.
pub fn read_conversation_tool_sequence_row(raw: &Value) -> ConversationToolSequenceRow {
    let tool_names = array_of(raw, "toolNames");
    let signature_hashes = array_of(raw, "signatureHashes");
    let has_arguments = array_of(raw, "hasArgsList");
    let start_nanos = array_of(raw, "startNanos");
    let calls = tool_names
        .iter()
        .enumerate()
        .filter_map(|(index, tool_name)| {
            let tool_name = read_string_value(Some(tool_name));
            if tool_name.is_empty() {
                return None;
            }
            let has_arguments = match has_arguments.get(index) {
                Some(Value::Number(number)) => number.as_f64() == Some(1.0),
                Some(Value::Bool(flag)) => *flag,
                Some(Value::String(text)) => text == "1",
                _ => false,
            };
            Some(ToolCallObservation {
                tool_name,
                signature_hash: Some(read_string_value(signature_hashes.get(index)))
                    .filter(|hash| !hash.is_empty()),
                has_arguments,
                start_time_unix_nano: to_non_negative_float(start_nanos.get(index)),
            })
        })
        .collect();
    ConversationToolSequenceRow {
        service_id: read_string_value(raw.get("serviceId")),
        conversation_key: read_string_value(raw.get("conversationKey")),
        agent_name: read_string_value(raw.get("agentName")),
        model: read_string_value(raw.get("model")),
        provider: read_string_value(raw.get("provider")),
        sample_trace_id: read_string_value(raw.get("sampleTraceId")),
        calls,
    }
}

/// `readServiceTurnsRow`.
pub fn read_service_turns_row(raw: &Value) -> ServiceTurnsRow {
    ServiceTurnsRow {
        service_id: read_string_value(raw.get("serviceId")),
        agent_name: read_string_value(raw.get("agentName")),
        model: read_string_value(raw.get("model")),
        provider: read_string_value(raw.get("provider")),
        recent_conversation_count: to_non_negative_int(raw.get("recentConversationCount")),
        recent_avg_turns: to_non_negative_float(raw.get("recentAvgTurns")),
        recent_max_turns: to_non_negative_int(raw.get("recentMaxTurns")),
        baseline_conversation_count: to_non_negative_int(raw.get("baselineConversationCount")),
        baseline_avg_turns: to_non_negative_float(raw.get("baselineAvgTurns")),
        sample_trace_id: read_string_value(raw.get("sampleTraceId")),
    }
}

fn push_time(statement: &mut Statement, at: DateTime<Utc>) {
    statement.push_param(ChParamType::DateTime64, clickhouse_time(at));
}

/// `buildToolSequenceStatement`: the window's tool calls of each conversation, in the order
/// ClickHouse read them, each as its tool, whether it had arguments and a `cityHash64` of the
/// tool and its arguments - computed inside ClickHouse, so the arguments never leave it.
pub fn tool_sequence_statement(
    project_id: Uuid,
    recent_start: DateTime<Utc>,
    now: DateTime<Utc>,
    min_repeats: u64,
    excluded_service_ids: &[String],
) -> Statement {
    let arguments = first_attribute_sql(&TOOL_CALL_ARGUMENTS_ATTRIBUTE_KEYS);
    let most = LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION;
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT serviceId, conversationKey, anyIf(agentName, agentName != '') AS agentName, \
         anyIf(model, model != '') AS model, anyIf(provider, provider != '') AS provider, \
         argMin(traceId, startTimeUnixNano) AS sampleTraceId, \
         groupArray({most})(toolName) AS toolNames, \
         groupArray({most})(signatureHash) AS signatureHashes, \
         groupArray({most})(hasArgs) AS hasArgsList, \
         groupArray({most})(startTimeUnixNano) AS startNanos \
         FROM (SELECT toString(primaryEntityId) AS serviceId, \
         {CONVERSATION_KEY_SQL} AS conversationKey, ifNull(llmAgentName, '') AS agentName, \
         {MODEL_SQL} AS model, ifNull(llmSystem, '') AS provider, traceId, startTimeUnixNano, \
         {TOOL_NAME_SQL} AS toolName, if({arguments} != '', 1, 0) AS hasArgs, \
         lower(hex(cityHash64({TOOL_NAME_SQL}, {arguments}))) AS signatureHash \
         FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(
        " AND isLlmSpan = 1 AND (llmCallKind = 'tool' OR ifNull(llmToolName, '') != '') \
         AND startTime >= ",
    );
    push_time(&mut statement, recent_start);
    statement.push_sql(" AND startTime < ");
    push_time(&mut statement, now);
    statement.push_sql(" AND retentionDate >= now()");
    push_service_filter(&mut statement, &[], excluded_service_ids);
    statement.push_sql(&format!(
        ") WHERE toolName != '' GROUP BY serviceId, conversationKey \
         HAVING count() >= {} \
         ORDER BY count() DESC, serviceId ASC, conversationKey ASC \
         LIMIT {LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}",
        min_repeats.max(2)
    ));
    statement
}

/// `buildTurnsSpikeStatement`: each service's agent's answers per conversation, the window's
/// conversations - those that began in it - against the baseline's. Reads no attribute.
pub fn turns_spike_statement(
    project_id: Uuid,
    recent_start: DateTime<Utc>,
    baseline_start: DateTime<Utc>,
    now: DateTime<Utc>,
    excluded_service_ids: &[String],
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT serviceId, agentName, \
         countIf(window = 'recent') AS recentConversationCount, \
         avgIf(turnCount, window = 'recent') AS recentAvgTurns, \
         maxIf(turnCount, window = 'recent') AS recentMaxTurns, \
         countIf(window = 'baseline') AS baselineConversationCount, \
         avgIf(turnCount, window = 'baseline') AS baselineAvgTurns, \
         argMaxIf(sampleTraceId, turnCount, window = 'recent') AS sampleTraceId, \
         anyIf(model, window = 'recent' AND model != '') AS model, \
         anyIf(provider, window = 'recent' AND provider != '') AS provider \
         FROM (SELECT toString(primaryEntityId) AS serviceId, \
         ifNull(llmAgentName, '') AS agentName, {CONVERSATION_KEY_SQL} AS conversationKey, \
         if(min(startTime) >= "
    ));
    push_time(&mut statement, recent_start);
    statement.push_sql(&format!(
        ", 'recent', 'baseline') AS window, countIf({IS_ANSWER_SQL}) AS turnCount, \
         argMin(traceId, startTimeUnixNano) AS sampleTraceId, \
         anyIf({MODEL_SQL}, llmRequestModel != '' OR llmResponseModel != '') AS model, \
         anyIf(ifNull(llmSystem, ''), ifNull(llmSystem, '') != '') AS provider \
         FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(&mut statement, baseline_start);
    statement.push_sql(" AND startTime < ");
    push_time(&mut statement, now);
    statement.push_sql(&format!(" AND retentionDate >= now() AND {IS_ANSWER_SQL}"));
    push_service_filter(&mut statement, &[], excluded_service_ids);
    statement.push_sql(&format!(
        " GROUP BY serviceId, agentName, conversationKey) GROUP BY serviceId, agentName \
         HAVING recentConversationCount >= {LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS} \
         ORDER BY recentAvgTurns DESC, serviceId ASC, agentName ASC \
         LIMIT {LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}"
    ));
    statement
}

/// The windows an insight names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLoopWindows {
    pub window_start: DateTime<Utc>,
    pub window_end: DateTime<Utc>,
    pub baseline_start: DateTime<Utc>,
    pub baseline_end: DateTime<Utc>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn looped_tool_evidence(tool: &LoopedTool) -> Value {
    let mut evidence = Map::new();
    evidence.insert("toolName".to_string(), json!(tool.tool_name));
    if let Some(hash) = &tool.signature_hash {
        evidence.insert("signatureHash".to_string(), json!(hash));
    }
    evidence.insert(
        "maxConsecutiveRepeats".to_string(),
        json!(tool.max_consecutive_repeats),
    );
    evidence.insert(
        "maxRepeatedCallsInConversation".to_string(),
        json!(tool.max_repeated_calls_in_conversation),
    );
    evidence.insert(
        "affectedConversationCount".to_string(),
        json!(tool.affected_conversation_count),
    );
    evidence.insert(
        "totalLoopToolCalls".to_string(),
        json!(tool.total_loop_tool_calls),
    );
    Value::Object(evidence)
}

/// `buildCandidate`: the insight a runaway agent becomes. It names the tool and the redacted
/// digest of its calls, never their arguments or a conversation.
pub fn tool_loop_candidate(
    finding: &ToolLoopFinding,
    service_name: Option<&str>,
    windows: ToolLoopWindows,
) -> InsightCandidate {
    let service_id = js::trim(&finding.service_id).to_string();
    let some = |value: String| Some(value).filter(|value| !value.is_empty());
    let safe_service_name = service_name.map(label).and_then(some);
    let safe_agent = some(label(&finding.agent_name));
    let safe_model = some(label(&finding.model));
    let safe_provider = some(label(&finding.provider));
    let safe_trace_id = finding
        .sample_trace_id
        .as_deref()
        .and_then(sanitize_trace_id);
    let service_label = safe_service_name
        .clone()
        .unwrap_or_else(|| service_id.clone());
    let agent_suffix = safe_agent
        .as_deref()
        .map(|agent| format!(" (agent {agent})"))
        .unwrap_or_default();

    let title = match (
        finding.detection_mode,
        &finding.primary_tool,
        &finding.turns_decision,
    ) {
        (DetectionMode::Both, Some(tool), Some(turns)) => format!(
            "AI tool loop on {} ({}x repeats) and {} avg turns in {service_label}",
            tool.tool_name,
            tool.max_repeated_calls_in_conversation,
            to_fixed(turns.recent_avg_turns, 1)
        ),
        (_, Some(tool), _) => format!(
            "AI tool loop: {} repeated {}x in {service_label}{agent_suffix}",
            tool.tool_name, tool.max_repeated_calls_in_conversation
        ),
        (_, None, turns) => format!(
            "AI agent turns spiked {}x to {} avg turns/conversation in {service_label}{agent_suffix}",
            to_fixed(turns.map_or(0.0, |turns| turns.turns_multiplier), 1),
            to_fixed(turns.map_or(0.0, |turns| turns.recent_avg_turns), 1)
        ),
    };

    let mut lines = vec![
        "**AI agent tool loop / excessive turns detected**".to_string(),
        String::new(),
        format!("- Service: {service_label}"),
    ];
    if let Some(agent) = &safe_agent {
        lines.push(format!("- Agent: `{agent}`"));
    }
    if let Some(model) = &safe_model {
        lines.push(format!("- Model: `{model}`"));
    }
    if let Some(provider) = &safe_provider {
        lines.push(format!("- Provider: `{provider}`"));
    }
    if let Some(tool) = &finding.primary_tool {
        lines.push(format!(
            "- Looped tool: `{}`{}",
            tool.tool_name,
            tool.signature_hash
                .as_deref()
                .map(|hash| format!(" (redacted signature `{hash}`)"))
                .unwrap_or_default()
        ));
        lines.push(format!(
            "- Max repeats in one conversation: {} ({} consecutive)",
            tool.max_repeated_calls_in_conversation, tool.max_consecutive_repeats
        ));
        lines.push(format!(
            "- Affected conversations (last {LLM_TOOL_LOOP_RECENT_WINDOW_HOURS}h): {} ({} loop tool calls)",
            tool.affected_conversation_count, tool.total_loop_tool_calls
        ));
        if finding.top_looped_tools.len() > 1 {
            lines.push(format!(
                "- Other looped tools: {}",
                finding
                    .top_looped_tools
                    .iter()
                    .skip(1)
                    .map(|other| format!(
                        "`{}` ({}x in {} conversations)",
                        other.tool_name,
                        other.max_repeated_calls_in_conversation,
                        other.affected_conversation_count
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if let (Some(row), Some(turns)) = (&finding.turns_row, &finding.turns_decision) {
        lines.push(format!(
            "- Recent turns per conversation (last {LLM_TOOL_LOOP_RECENT_WINDOW_HOURS}h): {} avg, {} max across {} conversations",
            to_fixed(turns.recent_avg_turns, 1),
            row.recent_max_turns,
            row.recent_conversation_count
        ));
        lines.push(format!(
            "- Baseline turns per conversation (prior {LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS}h): {} avg across {} conversations",
            to_fixed(turns.baseline_avg_turns, 1),
            row.baseline_conversation_count
        ));
        lines.push(format!(
            "- Turns multiplier: {}x",
            to_fixed(turns.turns_multiplier, 1)
        ));
    }
    if let Some(trace_id) = &safe_trace_id {
        lines.push(format!("- Representative trace: `{trace_id}`"));
    }

    let number = ou_telemetry::inventory::js::js_number_value;
    let mut evidence = Map::new();
    if !service_id.is_empty() {
        evidence.insert("serviceId".to_string(), json!(service_id));
    }
    for (key, value) in [
        ("serviceName", &safe_service_name),
        ("agentName", &safe_agent),
        ("model", &safe_model),
        ("provider", &safe_provider),
    ] {
        if let Some(value) = value {
            evidence.insert(key.to_string(), json!(value));
        }
    }
    evidence.insert(
        "detectionMode".to_string(),
        json!(finding.detection_mode.as_str()),
    );
    evidence.insert(
        "windowStartTime".to_string(),
        json!(iso(windows.window_start)),
    );
    evidence.insert("windowEndTime".to_string(), json!(iso(windows.window_end)));
    if finding.turns_decision.is_some() {
        evidence.insert(
            "baselineStartTime".to_string(),
            json!(iso(windows.baseline_start)),
        );
        evidence.insert(
            "baselineEndTime".to_string(),
            json!(iso(windows.baseline_end)),
        );
    }
    if let Some(tool) = &finding.primary_tool {
        evidence.insert("loopedToolName".to_string(), json!(tool.tool_name));
        if let Some(hash) = &tool.signature_hash {
            evidence.insert("loopedSignatureHash".to_string(), json!(hash));
        }
        evidence.insert(
            "maxConsecutiveRepeats".to_string(),
            json!(tool.max_consecutive_repeats),
        );
        evidence.insert(
            "maxRepeatedCallsInConversation".to_string(),
            json!(tool.max_repeated_calls_in_conversation),
        );
        evidence.insert(
            "affectedConversationCount".to_string(),
            json!(tool.affected_conversation_count),
        );
        evidence.insert(
            "totalLoopToolCalls".to_string(),
            json!(tool.total_loop_tool_calls),
        );
        evidence.insert(
            "topLoopedTools".to_string(),
            Value::Array(
                finding
                    .top_looped_tools
                    .iter()
                    .map(looped_tool_evidence)
                    .collect(),
            ),
        );
    }
    if let (Some(row), Some(turns)) = (&finding.turns_row, &finding.turns_decision) {
        evidence.insert(
            "recentConversationCount".to_string(),
            json!(row.recent_conversation_count),
        );
        evidence.insert(
            "recentAvgTurnsPerConversation".to_string(),
            number(turns.recent_avg_turns),
        );
        evidence.insert(
            "recentMaxTurnsPerConversation".to_string(),
            json!(row.recent_max_turns),
        );
        evidence.insert(
            "baselineConversationCount".to_string(),
            json!(row.baseline_conversation_count),
        );
        evidence.insert(
            "baselineAvgTurnsPerConversation".to_string(),
            number(turns.baseline_avg_turns),
        );
        evidence.insert(
            "turnsMultiplier".to_string(),
            number(turns.turns_multiplier),
        );
    }
    if let Some(trace_id) = &safe_trace_id {
        evidence.insert("sampleTraceId".to_string(), json!(trace_id));
    }

    InsightCandidate {
        insight_type: LLM_TOOL_LOOP,
        fingerprint: tool_loop_fingerprint(
            &service_id,
            safe_agent.as_deref().unwrap_or_default(),
            finding
                .primary_tool
                .as_ref()
                .map(|tool| tool.tool_name.as_str()),
        ),
        title,
        detail_markdown: lines.join("\n"),
        severity: finding.severity,
        evidence: json!({ "llmToolLoop": Value::Object(evidence) }),
        service_name: safe_service_name,
        telemetry_service_id: is_valid_uuid(&service_id)
            .then(|| Uuid::parse_str(&service_id).ok())
            .flatten(),
        telemetry_exception_id: None,
        trace_id: safe_trace_id,
        metric_name: None,
    }
}

/// Node's `LlmToolLoopDetector`. Reads the project's AI calls in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmToolLoopDetector;

#[async_trait]
impl InsightDetector for LlmToolLoopDetector {
    fn insight_type(&self) -> &'static str {
        LLM_TOOL_LOOP
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        // Fail closed: the company AI tools' private services are known before a span is read.
        let restricted = restricted_service_ids(ctx.pool, ctx.project_id).await?;
        let excluded = excluded_service_ids(&restricted);
        let recent_start = ctx.now - ChronoDuration::hours(LLM_TOOL_LOOP_RECENT_WINDOW_HOURS);
        let baseline_start =
            recent_start - ChronoDuration::hours(LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS);
        let min_repeats = effective_min_repeats(ctx.sensitivity_multiplier);
        let tools = tool_sequence_statement(
            ctx.project_id,
            recent_start,
            ctx.now,
            min_repeats,
            &excluded,
        );
        let turns = turns_spike_statement(
            ctx.project_id,
            recent_start,
            baseline_start,
            ctx.now,
            &excluded,
        );
        let settings = query_settings();
        let (tool_rows, turns_rows) = tokio::join!(
            clickhouse.query_statement_json_values(&tools, &settings),
            clickhouse.query_statement_json_values(&turns, &settings),
        );
        let tool_rows = tool_rows.map_err(|error| error.to_string())?;
        let turns_rows = turns_rows.map_err(|error| error.to_string())?;
        if tool_rows.is_empty() && turns_rows.is_empty() {
            return Ok(Vec::new());
        }
        let conversations: Vec<ConversationToolSequenceRow> = tool_rows
            .iter()
            .map(read_conversation_tool_sequence_row)
            .collect();
        let turns: Vec<ServiceTurnsRow> = turns_rows.iter().map(read_service_turns_row).collect();
        let findings = evaluate_tool_loop_data(
            &conversations,
            &turns,
            &restricted,
            ctx.sensitivity_multiplier,
        );
        if findings.is_empty() {
            return Ok(Vec::new());
        }
        let service_ids: Vec<String> = findings
            .iter()
            .map(|finding| finding.service_id.clone())
            .collect();
        let names = read_service_names(
            ctx.pool,
            ctx.project_id,
            &service_ids,
            "LlmToolLoopDetector",
        )
        .await;
        let windows = ToolLoopWindows {
            window_start: recent_start,
            window_end: ctx.now,
            baseline_start,
            baseline_end: recent_start,
        };
        Ok(findings
            .iter()
            .map(|finding| {
                let key = js::trim(&finding.service_id).to_lowercase();
                tool_loop_candidate(finding, names.get(&key).map(String::as_str), windows)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const SERVICE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const RESTRICTED: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    fn call(tool: &str, hash: Option<&str>, has_arguments: bool, at: f64) -> ToolCallObservation {
        ToolCallObservation {
            tool_name: tool.to_string(),
            signature_hash: hash.map(str::to_string),
            has_arguments,
            start_time_unix_nano: at,
        }
    }

    fn turns(
        service_id: &str,
        agent: &str,
        recent: u64,
        recent_avg: f64,
        baseline_avg: f64,
    ) -> ServiceTurnsRow {
        ServiceTurnsRow {
            service_id: service_id.to_string(),
            agent_name: agent.to_string(),
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            recent_conversation_count: recent,
            recent_avg_turns: recent_avg,
            recent_max_turns: 20,
            baseline_conversation_count: 100,
            baseline_avg_turns: baseline_avg,
            sample_trace_id: TRACE_ID.to_string(),
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn windows() -> ToolLoopWindows {
        ToolLoopWindows {
            window_start: at("2026-12-07T14:00:00Z"),
            window_end: at("2026-12-07T15:00:00Z"),
            baseline_start: at("2026-12-06T14:00:00Z"),
            baseline_end: at("2026-12-07T14:00:00Z"),
        }
    }

    #[test]
    fn a_calls_digest_is_stable_and_holds_none_of_its_arguments() {
        let secret = "{\"query\": \"confidential customer question for alice@example.com\"}";
        let first = hash_tool_call_signature("search_docs", secret);
        let second = hash_tool_call_signature(
            "SEARCH_DOCS",
            "{\"query\":   \"confidential customer question for alice@example.com\"}",
        );
        assert_eq!(first.len(), 20);
        assert!(first.starts_with("sig:"));
        assert!(first[4..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(first, second);
        assert_ne!(
            first,
            hash_tool_call_signature("search_docs", "{\"query\": \"other topic\"}")
        );
        assert!(!first.contains("alice") && !first.contains("confidential"));
        assert_eq!(
            sanitize_signature_hash(Some(" SIG:ABCDEF0123456789FFFF ")).as_deref(),
            Some("sig:abcdef0123456789")
        );
        assert_eq!(
            sanitize_signature_hash(Some("1234567890abcdef")).as_deref(),
            Some("sig:1234567890abcdef")
        );
        assert_eq!(sanitize_signature_hash(Some("abc")), None);
        assert_eq!(sanitize_signature_hash(Some("not hex at all")), None);
        assert_eq!(sanitize_signature_hash(None), None);
    }

    #[test]
    fn four_identical_calls_in_a_row_loop_and_three_do_not() {
        let sig = hash_tool_call_signature("search_docs", "{\"q\":\"pricing\"}");
        let three: Vec<ToolCallObservation> = (1..=3)
            .map(|n| call("search_docs", Some(&sig), true, f64::from(n) * 1000.0))
            .collect();
        assert!(analyze_conversation_tool_sequence(&three, 4).is_empty());
        let mut four = three.clone();
        four.push(call("search_docs", Some(&sig), true, 4000.0));
        assert_eq!(
            analyze_conversation_tool_sequence(&four, 4),
            [ConversationToolLoopMatch {
                tool_name: "search_docs".to_string(),
                signature_hash: Some(sig.clone()),
                has_arguments: true,
                max_consecutive_repeats: 4,
                total_repeats: 4,
            }]
        );
        // The same tool with other arguments each time is paging, not a loop.
        let pages: Vec<ToolCallObservation> = (1..=4)
            .map(|page| {
                let hash =
                    hash_tool_call_signature("list_tickets", &format!("{{\"page\":{page}}}"));
                call("list_tickets", Some(&hash), true, f64::from(page) * 1000.0)
            })
            .collect();
        assert!(analyze_conversation_tool_sequence(&pages, 4).is_empty());
    }

    #[test]
    fn interleaved_calls_loop_only_when_their_arguments_were_recorded() {
        let fetch = hash_tool_call_signature("fetch_order", "{\"id\":42}");
        let format = hash_tool_call_signature("format_json", "{\"mode\":\"pretty\"}");
        let interleaved: Vec<ToolCallObservation> = (0..7)
            .map(|n| {
                if n % 2 == 0 {
                    call("fetch_order", Some(&fetch), true, f64::from(n + 1) * 10.0)
                } else {
                    call("format_json", Some(&format), true, f64::from(n + 1) * 10.0)
                }
            })
            .collect();
        assert_eq!(
            analyze_conversation_tool_sequence(&interleaved, 4),
            [ConversationToolLoopMatch {
                tool_name: "fetch_order".to_string(),
                signature_hash: Some(fetch.clone()),
                has_arguments: true,
                max_consecutive_repeats: 1,
                total_repeats: 4,
            }]
        );
        let without: Vec<ToolCallObservation> = interleaved
            .iter()
            .map(|call| ToolCallObservation {
                has_arguments: false,
                ..call.clone()
            })
            .collect();
        assert!(analyze_conversation_tool_sequence(&without, 4).is_empty());
        let in_a_row: Vec<ToolCallObservation> = (1..=4)
            .map(|n| call("fetch_order", None, false, f64::from(n) * 10.0))
            .collect();
        let found = analyze_conversation_tool_sequence(&in_a_row, 4);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].signature_hash, None);
    }

    #[test]
    fn calls_are_put_in_time_order_before_streaks_are_counted() {
        let sig = hash_tool_call_signature("retry_api", "{\"x\":1}");
        let calls = vec![
            call("retry_api", Some(&sig), true, 40.0),
            call("other_tool", Some("sig:1111222233334444"), true, 50.0),
            call("retry_api", Some(&sig), true, 10.0),
            call("retry_api", Some(&sig), true, 30.0),
            call("retry_api", Some(&sig), true, 20.0),
        ];
        let found = analyze_conversation_tool_sequence(&calls, 4);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].max_consecutive_repeats, 4);
        // A call with no tool is no call.
        let unnamed: Vec<ToolCallObservation> = (1..=4)
            .map(|n| call("  ", None, false, f64::from(n)))
            .collect();
        assert!(analyze_conversation_tool_sequence(&unnamed, 4).is_empty());
    }

    #[test]
    fn the_repeats_asked_follow_the_detectors_tuning() {
        assert_eq!(effective_min_repeats(1.0), 4);
        assert_eq!(effective_min_repeats(1.5), 6);
        assert_eq!(effective_min_repeats(2.0), 8);
        assert_eq!(effective_min_repeats(f64::NAN), 4);
        assert_eq!(effective_min_repeats(0.5), 4);
    }

    #[test]
    fn turns_twice_their_baseline_and_eight_on_average_are_a_spike() {
        let decision = evaluate_turns_spike(5, 10.0, 10, 4.0, 1.0);
        assert!(decision.is_spike);
        assert_eq!(decision.turns_multiplier, 2.5);
        assert!(!evaluate_turns_spike(20, 7.9, 100, 2.0, 1.0).is_spike);
        // 1.71x.
        assert!(!evaluate_turns_spike(20, 12.0, 100, 7.0, 1.0).is_spike);
        assert!(!evaluate_turns_spike(4, 12.0, 50, 3.0, 1.0).is_spike);
        assert!(!evaluate_turns_spike(10, 12.0, 9, 3.0, 1.0).is_spike);
        assert!(!evaluate_turns_spike(10, 12.0, 50, 0.0, 1.0).is_spike);
        // 2.5x, where a tuning of 1.5 asks 3x.
        assert!(!evaluate_turns_spike(10, 10.0, 50, 4.0, 1.5).is_spike);
        // 3.1x.
        assert!(evaluate_turns_spike(10, 12.4, 50, 4.0, 1.5).is_spike);
        // Averages kept to two decimals, halves up.
        assert_eq!(
            evaluate_turns_spike(14, 12.5, 140, 4.0, 1.0).turns_multiplier,
            3.13
        );
    }

    #[test]
    fn a_loop_and_a_turns_spike_of_one_agent_are_one_high_finding() {
        let sig = hash_tool_call_signature("search_kb", "{\"q\":\"refund\"}");
        let conversations = vec![ConversationToolSequenceRow {
            service_id: SERVICE_A.to_string(),
            conversation_key: "c:private-conv-alice@example.com".to_string(),
            agent_name: "support-agent".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            provider: "anthropic".to_string(),
            sample_trace_id: TRACE_ID.to_string(),
            calls: (1..=5)
                .map(|n| call("search_kb", Some(&sig), true, f64::from(n) * 100.0))
                .collect(),
        }];
        let turns_rows = vec![ServiceTurnsRow {
            agent_name: "support-agent".to_string(),
            model: "claude-sonnet-4-5".to_string(),
            provider: "anthropic".to_string(),
            recent_conversation_count: 12,
            recent_avg_turns: 11.5,
            recent_max_turns: 18,
            baseline_conversation_count: 120,
            baseline_avg_turns: 3.5,
            ..turns(SERVICE_A, "", 0, 0.0, 0.0)
        }];
        let findings = evaluate_tool_loop_data(&conversations, &turns_rows, &HashSet::new(), 1.0);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].detection_mode, DetectionMode::Both);
        assert_eq!(findings[0].severity, "High");
        let candidate = tool_loop_candidate(&findings[0], Some("agent-runtime"), windows());
        let serialized = format!(
            "{} {} {}",
            candidate.title, candidate.detail_markdown, candidate.evidence
        );
        assert!(!serialized.contains("private-conv"), "{serialized}");
        assert!(!serialized.contains("alice@example.com"), "{serialized}");
        assert_eq!(
            candidate.fingerprint,
            format!("llm-tool-loop:{SERVICE_A}:support-agent:tool:search_kb")
        );
        assert_eq!(
            candidate.title,
            "AI tool loop on search_kb (5x repeats) and 11.5 avg turns in agent-runtime"
        );
        let evidence = &candidate.evidence["llmToolLoop"];
        assert_eq!(evidence["detectionMode"], "both");
        assert_eq!(evidence["loopedSignatureHash"], json!(sig));
        assert_eq!(evidence["recentAvgTurnsPerConversation"], 11.5);
        assert_eq!(evidence["baselineStartTime"], "2026-12-06T14:00:00.000Z");
        assert_eq!(
            candidate.detail_markdown,
            format!("**AI agent tool loop / excessive turns detected**\n\n- Service: agent-runtime\n- Agent: `support-agent`\n- Model: `claude-sonnet-4-5`\n- Provider: `anthropic`\n- Looped tool: `search_kb` (redacted signature `{sig}`)\n- Max repeats in one conversation: 5 (5 consecutive)\n- Affected conversations (last 1h): 1 (5 loop tool calls)\n- Recent turns per conversation (last 1h): 11.5 avg, 18 max across 12 conversations\n- Baseline turns per conversation (prior 24h): 3.5 avg across 120 conversations\n- Turns multiplier: 3.3x\n- Representative trace: `{TRACE_ID}`")
        );
    }

    #[test]
    fn restricted_services_are_left_out_and_at_most_five_are_filed() {
        let mut rows = vec![ServiceTurnsRow {
            recent_conversation_count: 50,
            recent_avg_turns: 25.0,
            ..turns(&RESTRICTED.to_uppercase(), "copilot", 50, 25.0, 3.0)
        }];
        for index in 0..(LLM_TOOL_LOOP_MAX_INSIGHTS as u64 + 3) {
            rows.push(turns(
                SERVICE_A,
                &format!("agent-{index}"),
                10 + index,
                9.0 + index as f64,
                3.0,
            ));
        }
        let restricted: HashSet<String> = [RESTRICTED.to_string()].into_iter().collect();
        let findings = evaluate_tool_loop_data(&[], &rows, &restricted, 1.0);
        assert_eq!(findings.len(), LLM_TOOL_LOOP_MAX_INSIGHTS);
        assert!(findings
            .iter()
            .all(|finding| finding.service_id == SERVICE_A
                && finding.detection_mode == DetectionMode::TurnsSpike));
        // The High first (four times their baseline or more), the most conversations first.
        assert_eq!(findings[0].agent_name, "agent-7");
        assert_eq!(findings[0].severity, "High");
    }

    #[test]
    fn loops_across_conversations_add_up_per_tool() {
        let invoice = |key: &str, count: u32| ConversationToolSequenceRow {
            service_id: SERVICE_A.to_string(),
            conversation_key: key.to_string(),
            agent_name: "billing-agent".to_string(),
            model: String::new(),
            provider: "openai".to_string(),
            sample_trace_id: TRACE_ID.to_string(),
            calls: (1..=count)
                .map(|n| {
                    call(
                        "query_invoice",
                        Some("1234567890abcdef"),
                        true,
                        f64::from(n),
                    )
                })
                .chain((1..=4).map(|n| {
                    call(
                        "lookup",
                        Some("feedfacecafebeef"),
                        true,
                        f64::from(n) + 100.0,
                    )
                }))
                .collect(),
        };
        let rows = vec![
            invoice("c:one", 4),
            invoice("c:two", 9),
            invoice("c:three", 3),
        ];
        let findings = evaluate_tool_loop_data(&rows, &[], &HashSet::new(), 1.0);
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding.detection_mode, DetectionMode::RepeatedToolCall);
        // Three conversations looped on `lookup`, two on `query_invoice`.
        let names: Vec<&str> = finding
            .top_looped_tools
            .iter()
            .map(|tool| tool.tool_name.as_str())
            .collect();
        assert_eq!(names, ["lookup", "query_invoice"]);
        let invoice_tool = &finding.top_looped_tools[1];
        assert_eq!(
            (
                invoice_tool.max_consecutive_repeats,
                invoice_tool.max_repeated_calls_in_conversation,
                invoice_tool.affected_conversation_count,
                invoice_tool.total_loop_tool_calls
            ),
            (9, 9, 2, 13)
        );
        assert_eq!(
            invoice_tool.signature_hash.as_deref(),
            Some("sig:1234567890abcdef")
        );
        // The severity is the primary tool's: four repeats in three conversations are Medium.
        // No model was named.
        assert_eq!(finding.severity, "Medium");
        assert_eq!(finding.model, "");
        let candidate = tool_loop_candidate(finding, None, windows());
        assert_eq!(
            candidate.title,
            format!("AI tool loop: lookup repeated 4x in {SERVICE_A} (agent billing-agent)")
        );
        assert!(candidate
            .detail_markdown
            .contains("- Other looped tools: `query_invoice` (9x in 2 conversations)"));
        let evidence = &candidate.evidence["llmToolLoop"];
        assert!(evidence.get("baselineStartTime").is_none());
        assert!(evidence.get("model").is_none());
        assert_eq!(
            evidence["topLoopedTools"][1]["signatureHash"],
            "sig:1234567890abcdef"
        );
    }

    #[test]
    fn rows_are_read_as_clickhouse_writes_them() {
        let row = read_conversation_tool_sequence_row(&json!({
            "serviceId": SERVICE_A,
            "conversationKey": "c:conv-1",
            "agentName": "billing-agent",
            "model": "gpt-4o",
            "provider": "openai",
            "sampleTraceId": TRACE_ID,
            "toolNames": ["query_invoice", "", "lookup"],
            "signatureHashes": ["1234567890abcdef", "x", ""],
            "hasArgsList": [1, 1, "0"],
            "startNanos": ["100", "200", 300],
        }));
        assert_eq!(
            row.calls,
            [
                call("query_invoice", Some("1234567890abcdef"), true, 100.0),
                call("lookup", None, false, 300.0),
            ]
        );
        let turns_row = read_service_turns_row(&json!({
            "serviceId": SERVICE_B,
            "agentName": "planner",
            "model": "claude-sonnet-4-5",
            "provider": "anthropic",
            "recentConversationCount": "14",
            "recentAvgTurns": "12.5",
            "recentMaxTurns": "24",
            "baselineConversationCount": "140",
            "baselineAvgTurns": null,
            "sampleTraceId": TRACE_ID,
        }));
        assert_eq!(turns_row.recent_avg_turns, 12.5);
        assert_eq!(turns_row.baseline_avg_turns, 0.0);
        assert_eq!(turns_row.recent_max_turns, 24);
        let standalone = evaluate_tool_loop_data(
            &[],
            &[ServiceTurnsRow {
                baseline_avg_turns: 4.0,
                ..turns_row
            }],
            &HashSet::new(),
            1.0,
        );
        let candidate = tool_loop_candidate(&standalone[0], Some("research-agent"), windows());
        assert_eq!(
            candidate.fingerprint,
            format!("llm-tool-loop:{SERVICE_B}:planner:turns-spike")
        );
        assert_eq!(
            candidate.title,
            "AI agent turns spiked 3.1x to 12.5 avg turns/conversation in research-agent (agent planner)"
        );
        assert_eq!(candidate.evidence["llmToolLoop"]["turnsMultiplier"], 3.13);
        assert!(candidate.evidence["llmToolLoop"]
            .get("loopedToolName")
            .is_none());
    }

    #[test]
    fn the_reads_hash_arguments_in_clickhouse_and_read_no_person() {
        let now = at("2026-12-07T15:00:00Z");
        let tools = tool_sequence_statement(
            Uuid::nil(),
            now - ChronoDuration::hours(1),
            now,
            4,
            &[RESTRICTED.to_string()],
        );
        let turns = turns_spike_statement(
            Uuid::nil(),
            now - ChronoDuration::hours(1),
            now - ChronoDuration::hours(25),
            now,
            &[RESTRICTED.to_string()],
        );
        assert!(tools.sql.contains("cityHash64"));
        assert!(tools.sql.contains("HAVING count() >= 4"));
        for sql in [&tools.sql, &turns.sql] {
            assert!(sql.contains("isLlmSpan = 1"), "{sql}");
            assert!(sql.contains("primaryEntityId NOT IN "), "{sql}");
            for private in [
                "llmUserMessagePreview",
                "llmUserEmail",
                "llmUserId",
                "gen_ai.prompt",
                "gen_ai.completion",
            ] {
                assert!(!sql.contains(private), "{private} is in {sql}");
            }
        }
        assert!(!turns.sql.contains("attributes"), "{}", turns.sql);
    }
}
