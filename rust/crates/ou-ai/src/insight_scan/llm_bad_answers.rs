//! AI Insights' bad AI answers (Node's `LlmBadAnswerSpikeDetector`): a service's model and
//! operation whose answers went bad - failed, refused, cut off, empty, or flagged by an
//! evaluation the app sent - at twice the rate of its own 24 hours before, or more, and five
//! points more, with enough calls on both sides to believe it.
//!
//! Stage one counts each slice's answers and bad answers over the last hour and the 24 hours
//! before from the spans' denormalized columns, never a prompt, an answer or who asked. Only for
//! a slice that went bad, stage two reads why its answers ended (`finish_reason`), keeping only
//! short codes - free text is dropped - and a read of it that fails leaves them out.
//! Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ParamOptions, Statement};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::llm_calls::{
    compare_ascii, excluded_service_ids, first_attribute_sql, is_valid_uuid, label_or_none,
    normalize_fingerprint_part, push_service_filter, query_settings, read_service_names,
    read_string_value, round_to, sanitize_trace_id, to_non_negative_int, IS_ANSWER_SQL, MODEL_SQL,
};
use super::{
    clickhouse_time, restricted_service_ids, to_fixed, DetectorContext, InsightCandidate,
    InsightDetector, LLM_BAD_ANSWER_SPIKE, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The window a spike is looked for in (`LLM_BAD_ANSWER_RECENT_WINDOW_HOURS`).
pub const LLM_BAD_ANSWER_RECENT_WINDOW_HOURS: i64 = 1;
/// The baseline: the 24 hours before it (`LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS`).
pub const LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest answers in the window (`LLM_BAD_ANSWER_MIN_RECENT_CALLS`).
pub const LLM_BAD_ANSWER_MIN_RECENT_CALLS: u64 = 20;
/// The fewest bad answers in the window (`LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS`).
pub const LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS: u64 = 5;
/// The fewest answers in the baseline (`LLM_BAD_ANSWER_MIN_BASELINE_CALLS`).
pub const LLM_BAD_ANSWER_MIN_BASELINE_CALLS: u64 = 20;
/// The rate's multiple of its baseline that is a spike (`LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER`).
pub const LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER: f64 = 2.0;
/// The points it must rise by too (`LLM_BAD_ANSWER_MIN_RATE_DELTA_PP`).
pub const LLM_BAD_ANSWER_MIN_RATE_DELTA_PP: f64 = 5.0;
/// One answer in four bad is High (`LLM_BAD_ANSWER_HIGH_SEVERITY_RATE_PERCENT`).
pub const LLM_BAD_ANSWER_HIGH_SEVERITY_RATE_PERCENT: f64 = 25.0;
/// Four times its baseline is High too (`LLM_BAD_ANSWER_HIGH_SEVERITY_MULTIPLIER`).
pub const LLM_BAD_ANSWER_HIGH_SEVERITY_MULTIPLIER: f64 = 4.0;
/// The most insights a scan files (`LLM_BAD_ANSWER_MAX_INSIGHTS`).
pub const LLM_BAD_ANSWER_MAX_INSIGHTS: usize = 5;
/// The most slices read (`LLM_BAD_ANSWER_MAX_ROWS`).
pub const LLM_BAD_ANSWER_MAX_ROWS: u32 = 500;
/// The most finish reasons an insight names (`LLM_BAD_ANSWER_MAX_FINISH_REASONS`).
pub const LLM_BAD_ANSWER_MAX_FINISH_REASONS: usize = 5;

/// Where a call says why its answer ended (`LlmFinishReasonAttributeKeys`), the first that
/// holds a value.
const FINISH_REASON_ATTRIBUTE_KEYS: [&str; 4] = [
    "gen_ai.response.finish_reasons",
    "gen_ai.response.finish_reason",
    "llm.response.finish_reason",
    // The Vercel AI SDK ("stop", "length", "content-filter", "tool-calls", ...).
    "ai.response.finishReason",
];

/// A failed call, by its status too, so the spans written before `llmIssues` count
/// (`IS_FAILED_SQL`).
const IS_FAILED_SQL: &str = "(statusCode = 2 OR has(llmIssues, 'failed'))";
/// A bad answer: a failed call or any issue (`IS_BAD_ANSWER_SQL`).
const IS_BAD_ANSWER_SQL: &str = "(statusCode = 2 OR notEmpty(llmIssues))";

/// What went wrong with an answer (`LlmAnswerIssue`), as the span's `llmIssues` stores it, in
/// the order every list shows them (`LlmAnswerIssueUtil.getAllIssues`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerIssue {
    Failed,
    Refused,
    CutOff,
    Empty,
    Flagged,
}

impl AnswerIssue {
    /// Every issue, in the order lists show them.
    pub const ALL: [AnswerIssue; 5] = [
        AnswerIssue::Failed,
        AnswerIssue::Refused,
        AnswerIssue::CutOff,
        AnswerIssue::Empty,
        AnswerIssue::Flagged,
    ];

    /// The value `llmIssues` stores.
    pub fn as_str(self) -> &'static str {
        match self {
            AnswerIssue::Failed => "failed",
            AnswerIssue::Refused => "refused",
            AnswerIssue::CutOff => "cut_off",
            AnswerIssue::Empty => "empty",
            AnswerIssue::Flagged => "flagged",
        }
    }

    /// What a person reads (`LlmAnswerIssueUtil.getInfo(issue).title`).
    pub fn title(self) -> &'static str {
        match self {
            AnswerIssue::Failed => "Failed",
            AnswerIssue::Refused => "Refused",
            AnswerIssue::CutOff => "Cut off",
            AnswerIssue::Empty => "Empty",
            AnswerIssue::Flagged => "Flagged",
        }
    }
}

/// A slice's bad answers of the window, by issue (`LlmBadAnswerIssueBreakdownEvidence`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IssueBreakdown {
    pub failed: u64,
    pub refused: u64,
    pub cut_off: u64,
    pub empty: u64,
    pub flagged: u64,
}

impl IssueBreakdown {
    fn count_of(&self, issue: AnswerIssue) -> u64 {
        match issue {
            AnswerIssue::Failed => self.failed,
            AnswerIssue::Refused => self.refused,
            AnswerIssue::CutOff => self.cut_off,
            AnswerIssue::Empty => self.empty,
            AnswerIssue::Flagged => self.flagged,
        }
    }
}

/// One service's model and operation over both windows (`LlmBadAnswerSliceRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BadAnswerSliceRow {
    pub service_id: String,
    pub model: String,
    pub operation_name: String,
    pub provider: String,
    pub recent_call_count: u64,
    pub recent_bad_answer_count: u64,
    pub baseline_call_count: u64,
    pub baseline_bad_answer_count: u64,
    pub issue_breakdown: IssueBreakdown,
    pub sample_trace_id: String,
}

/// `LlmBadAnswerSpikeDecision`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadAnswerSpikeDecision {
    pub is_spike: bool,
    pub recent_rate_percent: f64,
    pub baseline_rate_percent: f64,
    pub rate_multiplier: f64,
    pub rate_delta_percentage_points: f64,
    pub severity: &'static str,
}

/// A finish reason and how many bad answers ended with it (`LlmFinishReasonCountEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishReasonCount {
    pub reason: String,
    pub count: u64,
}

/// A slice that went bad (`LlmBadAnswerSpikeFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct BadAnswerSpikeFinding {
    pub row: BadAnswerSliceRow,
    pub decision: BadAnswerSpikeDecision,
    pub top_issue: Option<AnswerIssue>,
    pub top_finish_reasons: Vec<FinishReasonCount>,
}

/// `evaluateSpike`: a spike when the window has 20 answers and 5 bad ones, the baseline 20
/// answers, and the bad-answer rate rose by 5 points and to twice the baseline's (times the
/// detector's tuning, never below 1). A baseline without a bad answer is taken as half a bad
/// answer over its calls - at least 0.1% - so the multiple stays finite and still asks a real
/// jump.
pub fn evaluate_bad_answer_spike(
    recent_call_count: u64,
    recent_bad_answer_count: u64,
    baseline_call_count: u64,
    baseline_bad_answer_count: u64,
    sensitivity_multiplier: f64,
) -> BadAnswerSpikeDecision {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let recent_calls = recent_call_count;
    let recent_bad = recent_calls.min(recent_bad_answer_count);
    let baseline_calls = baseline_call_count;
    let baseline_bad = baseline_calls.min(baseline_bad_answer_count);

    let recent_rate_percent = if recent_calls > 0 {
        round_to((recent_bad as f64 / recent_calls as f64) * 100.0, 4)
    } else {
        0.0
    };
    let baseline_rate_percent = if baseline_calls > 0 {
        round_to((baseline_bad as f64 / baseline_calls as f64) * 100.0, 4)
    } else {
        0.0
    };
    let rate_delta_percentage_points = round_to(recent_rate_percent - baseline_rate_percent, 4);

    let mut rate_multiplier = 0.0;
    if recent_calls > 0 && baseline_calls > 0 && recent_bad > 0 {
        rate_multiplier = if baseline_rate_percent > 0.0 {
            round_to(recent_rate_percent / baseline_rate_percent, 4)
        } else {
            let floor_rate_percent = ((0.5 / baseline_calls as f64) * 100.0).max(0.1);
            round_to(recent_rate_percent / floor_rate_percent, 4)
        };
    }

    let is_spike = recent_calls >= LLM_BAD_ANSWER_MIN_RECENT_CALLS
        && recent_bad >= LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS
        && baseline_calls >= LLM_BAD_ANSWER_MIN_BASELINE_CALLS
        && rate_delta_percentage_points >= LLM_BAD_ANSWER_MIN_RATE_DELTA_PP
        && rate_multiplier >= LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER * sensitivity;

    BadAnswerSpikeDecision {
        is_spike,
        recent_rate_percent,
        baseline_rate_percent,
        rate_multiplier,
        rate_delta_percentage_points,
        severity: if recent_rate_percent >= LLM_BAD_ANSWER_HIGH_SEVERITY_RATE_PERCENT
            || rate_multiplier >= LLM_BAD_ANSWER_HIGH_SEVERITY_MULTIPLIER
        {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
    }
}

/// `pickTopIssue`: the issue of the most bad answers - the first of a tie - or none.
pub fn pick_top_issue(breakdown: &IssueBreakdown) -> Option<AnswerIssue> {
    let mut best = None;
    let mut best_count = 0;
    for issue in AnswerIssue::ALL {
        let count = breakdown.count_of(issue);
        if count > best_count {
            best_count = count;
            best = Some(issue);
        }
    }
    best
}

/// `buildFingerprint`: one insight per service, model and operation.
pub fn bad_answer_fingerprint(
    service_id: &str,
    model: Option<&str>,
    operation_name: Option<&str>,
) -> String {
    format!(
        "llm-bad-answer:{}:{}:{}",
        js::trim(service_id).to_lowercase(),
        normalize_fingerprint_part(model.unwrap_or_default(), "any"),
        normalize_fingerprint_part(operation_name.unwrap_or_default(), "any")
    )
}

/// `evaluateRows`: the slices that spiked, of the services a person may read about - the
/// biggest rise first, then the most bad answers, the biggest multiple, the fingerprint - at
/// most [`LLM_BAD_ANSWER_MAX_INSIGHTS`].
pub fn evaluate_bad_answer_rows(
    rows: &[BadAnswerSliceRow],
    restricted_service_ids: &HashSet<String>,
    sensitivity_multiplier: f64,
) -> Vec<BadAnswerSpikeFinding> {
    let mut findings: Vec<BadAnswerSpikeFinding> = rows
        .iter()
        .filter(|row| {
            let service = js::trim(&row.service_id).to_lowercase();
            !service.is_empty() && !restricted_service_ids.contains(&service)
        })
        .filter_map(|row| {
            let decision = evaluate_bad_answer_spike(
                row.recent_call_count,
                row.recent_bad_answer_count,
                row.baseline_call_count,
                row.baseline_bad_answer_count,
                sensitivity_multiplier,
            );
            decision.is_spike.then(|| BadAnswerSpikeFinding {
                row: row.clone(),
                decision,
                top_issue: pick_top_issue(&row.issue_breakdown),
                top_finish_reasons: Vec::new(),
            })
        })
        .collect();
    findings.sort_by(|a, b| {
        b.decision
            .rate_delta_percentage_points
            .total_cmp(&a.decision.rate_delta_percentage_points)
            .then_with(|| {
                b.row
                    .recent_bad_answer_count
                    .cmp(&a.row.recent_bad_answer_count)
            })
            .then_with(|| {
                b.decision
                    .rate_multiplier
                    .total_cmp(&a.decision.rate_multiplier)
            })
            .then_with(|| {
                compare_ascii(
                    &bad_answer_fingerprint(
                        &a.row.service_id,
                        Some(&a.row.model),
                        Some(&a.row.operation_name),
                    ),
                    &bad_answer_fingerprint(
                        &b.row.service_id,
                        Some(&b.row.model),
                        Some(&b.row.operation_name),
                    ),
                )
            })
    });
    findings.truncate(LLM_BAD_ANSWER_MAX_INSIGHTS);
    findings
}

/// `readRow`: a slice as stage one reads it.
pub fn read_bad_answer_row(raw: &Value) -> BadAnswerSliceRow {
    let count = |key: &str| to_non_negative_int(raw.get(key));
    BadAnswerSliceRow {
        service_id: read_string_value(raw.get("serviceId")),
        model: read_string_value(raw.get("model")),
        operation_name: read_string_value(raw.get("operationName")),
        provider: read_string_value(raw.get("provider")),
        recent_call_count: count("recentCallCount"),
        recent_bad_answer_count: count("recentBadAnswerCount"),
        baseline_call_count: count("baselineCallCount"),
        baseline_bad_answer_count: count("baselineBadAnswerCount"),
        issue_breakdown: IssueBreakdown {
            failed: count("failedCount"),
            refused: count("refusedCount"),
            cut_off: count("cutOffCount"),
            empty: count("emptyCount"),
            flagged: count("flaggedCount"),
        },
        sample_trace_id: read_string_value(raw.get("sampleTraceId")),
    }
}

/// Whether a finish reason is a short code (`SAFE_FINISH_REASON_REGEX`): any other text may be
/// a person's words and is dropped.
fn is_safe_finish_reason(token: &str) -> bool {
    (1..=40).contains(&token.len())
        && token.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'.' | b'-')
        })
}

fn lower_trimmed(text: &str) -> String {
    js::trim(text).to_lowercase()
}

/// `parseFinishReasons`: the short codes a finish reason holds - a JSON list, a comma list or
/// one - lower case; anything else is dropped outright.
pub fn parse_finish_reasons(raw: &Value) -> Vec<String> {
    let strings_of = |items: &[Value]| -> Vec<String> {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(lower_trimmed)
            .collect()
    };
    let candidates: Vec<String> = match raw {
        Value::Array(items) => strings_of(items),
        Value::String(text) => {
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                return Vec::new();
            }
            if trimmed.starts_with('[') {
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(Value::Array(items)) => strings_of(&items),
                    Ok(_) => Vec::new(),
                    Err(_) => return Vec::new(),
                }
            } else if trimmed.contains(',') {
                trimmed.split(',').map(lower_trimmed).collect()
            } else {
                vec![trimmed.to_lowercase()]
            }
        }
        _ => Vec::new(),
    };
    candidates
        .into_iter()
        .filter(|token| is_safe_finish_reason(token))
        .collect()
}

/// `aggregateFinishReasonRows`: the finish reasons of a slice's bad answers, the commonest
/// first, then by name, at most [`LLM_BAD_ANSWER_MAX_FINISH_REASONS`].
pub fn aggregate_finish_reason_rows(rows: &[Value]) -> Vec<FinishReasonCount> {
    let mut counts: HashMap<String, u64> = HashMap::new();
    for row in rows {
        let row_count = to_non_negative_int(row.get("reasonCount"));
        if row_count == 0 {
            continue;
        }
        for reason in parse_finish_reasons(row.get("rawFinishReason").unwrap_or(&Value::Null)) {
            *counts.entry(reason).or_insert(0) += row_count;
        }
    }
    let mut reasons: Vec<FinishReasonCount> = counts
        .into_iter()
        .map(|(reason, count)| FinishReasonCount { reason, count })
        .collect();
    reasons.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| compare_ascii(&a.reason, &b.reason))
    });
    reasons.truncate(LLM_BAD_ANSWER_MAX_FINISH_REASONS);
    reasons
}

fn push_time(statement: &mut Statement, at: DateTime<Utc>) {
    statement.push_param(ChParamType::DateTime64, clickhouse_time(at));
}

/// `buildQueryStatement`: stage one - each service's model and operation, its answers and bad
/// answers in the window and the baseline, the window's by issue, and its latest bad answer's
/// trace.
pub fn bad_answer_statement(
    project_id: Uuid,
    recent_start: DateTime<Utc>,
    baseline_start: DateTime<Utc>,
    now: DateTime<Utc>,
    excluded_service_ids: &[String],
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT toString(primaryEntityId) AS serviceId, {MODEL_SQL} AS model, \
         ifNull(llmOperation, '') AS operationName, \
         anyIf(ifNull(llmSystem, ''), ifNull(llmSystem, '') != '') AS provider, "
    ));
    statement.push_sql("countIf(startTime >= ");
    push_time(&mut statement, recent_start);
    statement.push_sql(") AS recentCallCount, countIf(startTime >= ");
    push_time(&mut statement, recent_start);
    statement.push_sql(&format!(
        " AND {IS_BAD_ANSWER_SQL}) AS recentBadAnswerCount, countIf(startTime < "
    ));
    push_time(&mut statement, recent_start);
    statement.push_sql(") AS baselineCallCount, countIf(startTime < ");
    push_time(&mut statement, recent_start);
    statement.push_sql(&format!(
        " AND {IS_BAD_ANSWER_SQL}) AS baselineBadAnswerCount, "
    ));
    for (condition, alias) in [
        (IS_FAILED_SQL.to_string(), "failedCount"),
        ("has(llmIssues, 'refused')".to_string(), "refusedCount"),
        ("has(llmIssues, 'cut_off')".to_string(), "cutOffCount"),
        ("has(llmIssues, 'empty')".to_string(), "emptyCount"),
        ("has(llmIssues, 'flagged')".to_string(), "flaggedCount"),
    ] {
        statement.push_sql("countIf(startTime >= ");
        push_time(&mut statement, recent_start);
        statement.push_sql(&format!(" AND {condition}) AS {alias}, "));
    }
    statement.push_sql("argMaxIf(traceId, startTimeUnixNano, startTime >= ");
    push_time(&mut statement, recent_start);
    statement.push_sql(&format!(
        " AND {IS_BAD_ANSWER_SQL}) AS sampleTraceId FROM SpanItemV3 WHERE projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(&mut statement, baseline_start);
    statement.push_sql(" AND startTime < ");
    push_time(&mut statement, now);
    statement.push_sql(&format!(" AND retentionDate >= now() AND {IS_ANSWER_SQL}"));
    push_service_filter(&mut statement, &[], excluded_service_ids);
    statement.push_sql(&format!(
        " GROUP BY serviceId, model, operationName \
         HAVING recentCallCount >= {LLM_BAD_ANSWER_MIN_RECENT_CALLS} \
         AND recentBadAnswerCount >= {LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS} \
         ORDER BY recentBadAnswerCount DESC, serviceId ASC, model ASC, operationName ASC \
         LIMIT {LLM_BAD_ANSWER_MAX_ROWS}"
    ));
    statement
}

/// `buildFinishReasonsStatement`: stage two - why one slice's bad answers of the window ended.
pub fn finish_reasons_statement(
    project_id: Uuid,
    recent_start: DateTime<Utc>,
    now: DateTime<Utc>,
    service_id: &str,
    model: &str,
    operation_name: &str,
    excluded_service_ids: &[String],
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT {} AS rawFinishReason, count() AS reasonCount FROM SpanItemV3 WHERE projectId = ",
        first_attribute_sql(&FINISH_REASON_ATTRIBUTE_KEYS)
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND primaryEntityId = ");
    statement.push_param(ChParamType::String, service_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(&mut statement, recent_start);
    statement.push_sql(" AND startTime < ");
    push_time(&mut statement, now);
    statement.push_sql(&format!(
        " AND retentionDate >= now() AND {IS_ANSWER_SQL} AND {IS_BAD_ANSWER_SQL}"
    ));
    if !model.is_empty() {
        statement.push_sql(&format!(" AND {MODEL_SQL} = "));
        statement.push_text_param(model, ParamOptions::plain());
    }
    if !operation_name.is_empty() {
        statement.push_sql(" AND ifNull(llmOperation, '') = ");
        statement.push_text_param(operation_name, ParamOptions::plain());
    }
    push_service_filter(&mut statement, &[], excluded_service_ids);
    statement.push_sql(
        " GROUP BY rawFinishReason HAVING rawFinishReason != '' ORDER BY reasonCount DESC LIMIT 20",
    );
    statement
}

/// The windows an insight names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadAnswerWindows {
    pub window_start: DateTime<Utc>,
    pub window_end: DateTime<Utc>,
    pub baseline_start: DateTime<Utc>,
    pub baseline_end: DateTime<Utc>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildCandidate`: the insight a slice that went bad becomes. Every label it quotes is on one
/// redacted line; no prompt, answer or person is in it.
pub fn bad_answer_candidate(
    finding: &BadAnswerSpikeFinding,
    service_name: Option<&str>,
    windows: BadAnswerWindows,
) -> InsightCandidate {
    let row = &finding.row;
    let decision = &finding.decision;
    let service_id = js::trim(&row.service_id).to_string();
    let safe_service_name = service_name.and_then(label_or_none);
    let safe_model = label_or_none(&row.model);
    let safe_operation = label_or_none(&row.operation_name);
    let safe_provider = label_or_none(&row.provider);
    let safe_trace_id = sanitize_trace_id(&row.sample_trace_id);

    let subject: Vec<&str> = [safe_model.as_deref(), safe_operation.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let subject_label = if subject.is_empty() {
        "LLM calls".to_string()
    } else {
        subject.join(" ")
    };
    let service_label = safe_service_name
        .clone()
        .unwrap_or_else(|| service_id.clone());

    let issue_parts: Vec<String> = AnswerIssue::ALL
        .into_iter()
        .filter_map(|issue| {
            let count = row.issue_breakdown.count_of(issue);
            (count > 0).then(|| format!("{}: {count}", issue.title()))
        })
        .collect();

    let mut lines = vec![
        "**AI bad-answer rate spike detected**".to_string(),
        String::new(),
        format!("- Service: {service_label}"),
    ];
    if let Some(model) = &safe_model {
        lines.push(format!("- Model: `{model}`"));
    }
    if let Some(operation) = &safe_operation {
        lines.push(format!("- Operation: `{operation}`"));
    }
    if let Some(provider) = &safe_provider {
        lines.push(format!("- Provider: `{provider}`"));
    }
    lines.push(format!(
        "- Recent bad-answer rate (last {LLM_BAD_ANSWER_RECENT_WINDOW_HOURS}h): {}% ({}/{} calls)",
        to_fixed(decision.recent_rate_percent, 1),
        row.recent_bad_answer_count,
        row.recent_call_count
    ));
    lines.push(format!(
        "- Baseline bad-answer rate (prior {LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS}h): {}% ({}/{} calls)",
        to_fixed(decision.baseline_rate_percent, 1),
        row.baseline_bad_answer_count,
        row.baseline_call_count
    ));
    lines.push(format!(
        "- Jump: {}x (+{}pp)",
        to_fixed(decision.rate_multiplier, 1),
        to_fixed(decision.rate_delta_percentage_points, 1)
    ));
    if !issue_parts.is_empty() {
        lines.push(format!(
            "- Bad-answer breakdown: {}",
            issue_parts.join(", ")
        ));
    }
    if !finding.top_finish_reasons.is_empty() {
        lines.push(format!(
            "- Top finish reasons: {}",
            finding
                .top_finish_reasons
                .iter()
                .map(|item| format!("`{}` ({})", item.reason, item.count))
                .collect::<Vec<_>>()
                .join(", ")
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
        ("model", &safe_model),
        ("operationName", &safe_operation),
        ("provider", &safe_provider),
    ] {
        if let Some(value) = value {
            evidence.insert(key.to_string(), json!(value));
        }
    }
    evidence.insert(
        "windowStartTime".to_string(),
        json!(iso(windows.window_start)),
    );
    evidence.insert("windowEndTime".to_string(), json!(iso(windows.window_end)));
    evidence.insert(
        "baselineStartTime".to_string(),
        json!(iso(windows.baseline_start)),
    );
    evidence.insert(
        "baselineEndTime".to_string(),
        json!(iso(windows.baseline_end)),
    );
    evidence.insert("recentCallCount".to_string(), json!(row.recent_call_count));
    evidence.insert(
        "recentBadAnswerCount".to_string(),
        json!(row.recent_bad_answer_count),
    );
    evidence.insert(
        "recentBadAnswerRatePercent".to_string(),
        number(decision.recent_rate_percent),
    );
    evidence.insert(
        "baselineCallCount".to_string(),
        json!(row.baseline_call_count),
    );
    evidence.insert(
        "baselineBadAnswerCount".to_string(),
        json!(row.baseline_bad_answer_count),
    );
    evidence.insert(
        "baselineBadAnswerRatePercent".to_string(),
        number(decision.baseline_rate_percent),
    );
    evidence.insert(
        "rateMultiplier".to_string(),
        number(decision.rate_multiplier),
    );
    evidence.insert(
        "rateDeltaPercentagePoints".to_string(),
        number(decision.rate_delta_percentage_points),
    );
    let breakdown = &row.issue_breakdown;
    evidence.insert(
        "issueBreakdown".to_string(),
        json!({
            "failed": breakdown.failed,
            "refused": breakdown.refused,
            "cutOff": breakdown.cut_off,
            "empty": breakdown.empty,
            "flagged": breakdown.flagged,
        }),
    );
    if let Some(issue) = finding.top_issue {
        evidence.insert("topIssue".to_string(), json!(issue.as_str()));
    }
    if !finding.top_finish_reasons.is_empty() {
        evidence.insert(
            "topFinishReasons".to_string(),
            Value::Array(
                finding
                    .top_finish_reasons
                    .iter()
                    .map(|item| json!({ "reason": item.reason, "count": item.count }))
                    .collect(),
            ),
        );
    }
    if let Some(trace_id) = &safe_trace_id {
        evidence.insert("sampleTraceId".to_string(), json!(trace_id));
    }

    let top_issue_title = finding
        .top_issue
        .map(|issue| format!(" ({})", issue.title()))
        .unwrap_or_default();
    InsightCandidate {
        insight_type: LLM_BAD_ANSWER_SPIKE,
        fingerprint: bad_answer_fingerprint(
            &service_id,
            safe_model.as_deref(),
            safe_operation.as_deref(),
        ),
        title: format!(
            "AI bad answers spiked to {}%{top_issue_title} on {subject_label} in {service_label}",
            to_fixed(decision.recent_rate_percent, 1)
        ),
        detail_markdown: lines.join("\n"),
        severity: decision.severity,
        evidence: json!({ "llmBadAnswer": Value::Object(evidence) }),
        service_name: safe_service_name,
        telemetry_service_id: is_valid_uuid(&service_id)
            .then(|| Uuid::parse_str(&service_id).ok())
            .flatten(),
        telemetry_exception_id: None,
        trace_id: safe_trace_id,
        metric_name: None,
    }
}

/// Node's `LlmBadAnswerSpikeDetector`. Reads the project's AI calls in ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmBadAnswerSpikeDetector;

#[async_trait]
impl InsightDetector for LlmBadAnswerSpikeDetector {
    fn insight_type(&self) -> &'static str {
        LLM_BAD_ANSWER_SPIKE
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        // Fail closed: the company AI tools' private services are known before a span is read.
        let restricted = restricted_service_ids(ctx.pool, ctx.project_id).await?;
        let excluded = excluded_service_ids(&restricted);
        let recent_start = ctx.now - ChronoDuration::hours(LLM_BAD_ANSWER_RECENT_WINDOW_HOURS);
        let baseline_start =
            recent_start - ChronoDuration::hours(LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS);
        let statement = bad_answer_statement(
            ctx.project_id,
            recent_start,
            baseline_start,
            ctx.now,
            &excluded,
        );
        let rows = clickhouse
            .query_statement_json_values(&statement, &query_settings())
            .await
            .map_err(|error| error.to_string())?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let slices: Vec<BadAnswerSliceRow> = rows.iter().map(read_bad_answer_row).collect();
        let mut findings =
            evaluate_bad_answer_rows(&slices, &restricted, ctx.sensitivity_multiplier);
        if findings.is_empty() {
            return Ok(Vec::new());
        }

        // Stage two, for the slices that went bad only, and best effort.
        for finding in &mut findings {
            let service_id = js::trim(&finding.row.service_id).to_string();
            if !is_valid_uuid(&service_id) {
                continue;
            }
            let statement = finish_reasons_statement(
                ctx.project_id,
                recent_start,
                ctx.now,
                &service_id,
                &finding.row.model,
                &finding.row.operation_name,
                &excluded,
            );
            match clickhouse
                .query_statement_json_values(&statement, &query_settings())
                .await
            {
                Ok(rows) => finding.top_finish_reasons = aggregate_finish_reason_rows(&rows),
                Err(error) => tracing::debug!(
                    project_id = %ctx.project_id,
                    service_id = %service_id,
                    %error,
                    "LlmBadAnswerSpikeDetector: could not read finish reasons"
                ),
            }
        }

        let service_ids: Vec<String> = findings
            .iter()
            .map(|finding| finding.row.service_id.clone())
            .collect();
        let names = read_service_names(
            ctx.pool,
            ctx.project_id,
            &service_ids,
            "LlmBadAnswerSpikeDetector",
        )
        .await;
        let windows = BadAnswerWindows {
            window_start: recent_start,
            window_end: ctx.now,
            baseline_start,
            baseline_end: recent_start,
        };
        Ok(findings
            .iter()
            .map(|finding| {
                let key = js::trim(&finding.row.service_id).to_lowercase();
                bad_answer_candidate(finding, names.get(&key).map(String::as_str), windows)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insight_scan::llm_calls::{sanitize_label, MAX_LABEL_LENGTH};

    const SERVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const SERVICE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const RESTRICTED: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    fn slice(service_id: &str, model: &str, recent_bad: u64) -> BadAnswerSliceRow {
        BadAnswerSliceRow {
            service_id: service_id.to_string(),
            model: model.to_string(),
            operation_name: "chat".to_string(),
            provider: "openai".to_string(),
            recent_call_count: 100,
            recent_bad_answer_count: recent_bad,
            baseline_call_count: 1000,
            baseline_bad_answer_count: 20,
            issue_breakdown: IssueBreakdown {
                failed: 5,
                refused: 4,
                cut_off: 6,
                empty: 1,
                flagged: 2,
            },
            sample_trace_id: TRACE_ID.to_string(),
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_rate_twice_its_baseline_and_five_points_up_is_a_spike() {
        // 2% -> 18%: 9x, +16pp.
        let decision = evaluate_bad_answer_spike(100, 18, 1000, 20, 1.0);
        assert!(decision.is_spike);
        assert_eq!(decision.recent_rate_percent, 18.0);
        assert_eq!(decision.baseline_rate_percent, 2.0);
        assert_eq!(decision.rate_multiplier, 9.0);
        assert_eq!(decision.rate_delta_percentage_points, 16.0);
        assert_eq!(decision.severity, "High");
        // 5% -> 10%: exactly 2x and +5pp, Medium.
        let edge = evaluate_bad_answer_spike(100, 10, 200, 10, 1.0);
        assert!(edge.is_spike);
        assert_eq!(
            (edge.rate_multiplier, edge.rate_delta_percentage_points),
            (2.0, 5.0)
        );
        assert_eq!(edge.severity, "Medium");
        // 10% -> 15%: +5pp but 1.5x.
        let short = evaluate_bad_answer_spike(100, 15, 200, 20, 1.0);
        assert!(!short.is_spike);
        assert_eq!(short.rate_multiplier, 1.5);
        // 1% -> 4%: 4x but +3pp.
        let small = evaluate_bad_answer_spike(200, 8, 1000, 10, 1.0);
        assert!(!small.is_spike);
        assert_eq!(
            (small.rate_multiplier, small.rate_delta_percentage_points),
            (4.0, 3.0)
        );
        // 15% -> 24%: +9pp but 1.6x.
        let soft = evaluate_bad_answer_spike(100, 24, 200, 30, 1.0);
        assert!(!soft.is_spike);
        assert_eq!(soft.rate_multiplier, 1.6);
    }

    #[test]
    fn too_few_calls_or_bad_answers_are_no_spike() {
        assert!(!evaluate_bad_answer_spike(19, 19, 500, 5, 1.0).is_spike);
        assert!(!evaluate_bad_answer_spike(20, 4, 500, 5, 1.0).is_spike);
        assert!(!evaluate_bad_answer_spike(50, 25, 19, 1, 1.0).is_spike);
        // More bad answers than calls count as the calls.
        let clamped = evaluate_bad_answer_spike(20, 40, 500, 5, 1.0);
        assert_eq!(clamped.recent_rate_percent, 100.0);
    }

    #[test]
    fn a_baseline_without_bad_answers_keeps_the_multiple_finite() {
        let decision = evaluate_bad_answer_spike(100, 6, 100, 0, 1.0);
        assert!(decision.is_spike);
        assert!(decision.rate_multiplier.is_finite() && decision.rate_multiplier >= 2.0);
        assert_eq!(decision.rate_multiplier, 12.0);
        assert_eq!(decision.rate_delta_percentage_points, 6.0);
        // A tuned-down detector needs a bigger multiple; a tuning below one, or none, is none.
        assert!(evaluate_bad_answer_spike(100, 10, 500, 20, 1.0).is_spike);
        assert!(!evaluate_bad_answer_spike(100, 10, 500, 20, 1.5).is_spike);
        assert!(evaluate_bad_answer_spike(100, 14, 500, 20, 1.5).is_spike);
        assert!(evaluate_bad_answer_spike(100, 10, 500, 20, f64::NAN).is_spike);
        // A quarter of the answers bad is High at 2.5x.
        assert_eq!(
            evaluate_bad_answer_spike(100, 25, 200, 20, 1.0).severity,
            "High"
        );
    }

    #[test]
    fn the_top_issue_is_the_commonest_the_first_of_a_tie() {
        let breakdown = |failed, refused, cut_off, empty, flagged| IssueBreakdown {
            failed,
            refused,
            cut_off,
            empty,
            flagged,
        };
        assert_eq!(
            pick_top_issue(&breakdown(8, 2, 1, 0, 0)),
            Some(AnswerIssue::Failed)
        );
        assert_eq!(
            pick_top_issue(&breakdown(1, 7, 2, 0, 0)),
            Some(AnswerIssue::Refused)
        );
        assert_eq!(
            pick_top_issue(&breakdown(1, 1, 9, 0, 0)),
            Some(AnswerIssue::CutOff)
        );
        assert_eq!(
            pick_top_issue(&breakdown(0, 0, 0, 6, 2)),
            Some(AnswerIssue::Empty)
        );
        assert_eq!(
            pick_top_issue(&breakdown(0, 0, 0, 1, 11)),
            Some(AnswerIssue::Flagged)
        );
        assert_eq!(
            pick_top_issue(&breakdown(3, 3, 0, 0, 0)),
            Some(AnswerIssue::Failed)
        );
        assert_eq!(pick_top_issue(&IssueBreakdown::default()), None);
    }

    #[test]
    fn only_short_finish_codes_are_kept() {
        assert_eq!(
            parse_finish_reasons(&json!("[\"length\", \"content_filter\"]")),
            ["length", "content_filter"]
        );
        assert_eq!(parse_finish_reasons(&json!("MAX_TOKENS")), ["max_tokens"]);
        assert!(parse_finish_reasons(&json!(
            "Refused prompt from alice@example.com about billing"
        ))
        .is_empty());
        assert_eq!(
            parse_finish_reasons(&json!("[\"stop\", \"user prompt leaked here\", \"error\"]")),
            ["stop", "error"]
        );
        assert_eq!(
            parse_finish_reasons(&json!("stop, LENGTH")),
            ["stop", "length"]
        );
        assert_eq!(
            parse_finish_reasons(&json!(["Tool-Calls", 7])),
            ["tool-calls"]
        );
        assert!(parse_finish_reasons(&json!("[not json")).is_empty());
        assert!(parse_finish_reasons(&json!("{\"a\":1}")).is_empty());
        assert!(parse_finish_reasons(&json!("")).is_empty());
        assert!(parse_finish_reasons(&Value::Null).is_empty());
    }

    #[test]
    fn the_finish_reasons_are_added_up_the_commonest_first() {
        let rows = vec![
            json!({ "rawFinishReason": "[\"max_tokens\"]", "reasonCount": "10" }),
            json!({ "rawFinishReason": "refusal", "reasonCount": "2" }),
            json!({ "rawFinishReason": "raw user prompt that must be dropped", "reasonCount": "5" }),
            json!({ "rawFinishReason": "max_tokens, refusal", "reasonCount": 1 }),
            json!({ "rawFinishReason": "length", "reasonCount": 0 }),
        ];
        assert_eq!(
            aggregate_finish_reason_rows(&rows),
            [
                FinishReasonCount {
                    reason: "max_tokens".to_string(),
                    count: 11
                },
                FinishReasonCount {
                    reason: "refusal".to_string(),
                    count: 3
                },
            ]
        );
        let many: Vec<Value> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|reason| json!({ "rawFinishReason": reason, "reasonCount": 1 }))
            .collect();
        let kept = aggregate_finish_reason_rows(&many);
        assert_eq!(kept.len(), 5);
        assert_eq!(kept[0].reason, "a");
    }

    #[test]
    fn a_fingerprint_is_stable_and_one_per_model_and_operation() {
        let upper = bad_answer_fingerprint(&SERVICE_A.to_uppercase(), Some("gpt-4o"), Some("chat"));
        assert_eq!(upper, format!("llm-bad-answer:{SERVICE_A}:gpt-4o:chat"));
        assert_eq!(
            upper,
            bad_answer_fingerprint(SERVICE_A, Some("GPT-4O"), Some("chat"))
        );
        assert_ne!(
            upper,
            bad_answer_fingerprint(SERVICE_A, Some("claude-sonnet-4-5"), Some("chat"))
        );
        assert_ne!(
            upper,
            bad_answer_fingerprint(SERVICE_A, Some("gpt-4o"), Some("generate_content"))
        );
        assert_eq!(
            bad_answer_fingerprint(SERVICE_A, None, None),
            format!("llm-bad-answer:{SERVICE_A}:any:any")
        );
    }

    #[test]
    fn a_restricted_service_is_left_out_and_at_most_five_are_filed() {
        let mut rows = vec![slice(&RESTRICTED.to_uppercase(), "claude-opus-4-1", 95)];
        for index in 0..(LLM_BAD_ANSWER_MAX_INSIGHTS as u64 + 3) {
            rows.push(slice(SERVICE_A, &format!("model-{index}"), 15 + index * 5));
        }
        // No service: never filed.
        rows.push(slice("  ", "gpt-4o", 90));
        let restricted: HashSet<String> = [RESTRICTED.to_string()].into_iter().collect();
        let findings = evaluate_bad_answer_rows(&rows, &restricted, 1.0);
        assert_eq!(findings.len(), LLM_BAD_ANSWER_MAX_INSIGHTS);
        assert!(findings
            .iter()
            .all(|finding| finding.row.service_id == SERVICE_A));
        // The biggest rise first.
        assert_eq!(
            findings[0].row.model,
            format!("model-{}", LLM_BAD_ANSWER_MAX_INSIGHTS + 2)
        );
        assert_eq!(findings[0].top_issue, Some(AnswerIssue::CutOff));
    }

    #[test]
    fn a_row_is_read_as_clickhouse_writes_it() {
        let row = read_bad_answer_row(&json!({
            "serviceId": SERVICE_A,
            "model": " gpt-4o ",
            "operationName": "chat",
            "provider": "openai",
            "recentCallCount": "100",
            "recentBadAnswerCount": "18",
            "baselineCallCount": "1000",
            "baselineBadAnswerCount": "20",
            "failedCount": "5",
            "refusedCount": "4",
            "cutOffCount": "6",
            "emptyCount": "1",
            "flaggedCount": "2",
            "sampleTraceId": TRACE_ID,
        }));
        assert_eq!(row, slice(SERVICE_A, "gpt-4o", 18));
    }

    #[test]
    fn the_insight_names_the_slice_its_rates_and_why_without_a_person() {
        let mut finding = evaluate_bad_answer_rows(
            &[BadAnswerSliceRow {
                model: "claude-sonnet-4-5".to_string(),
                provider: "anthropic".to_string(),
                recent_call_count: 80,
                recent_bad_answer_count: 20,
                baseline_call_count: 800,
                baseline_bad_answer_count: 16,
                issue_breakdown: IssueBreakdown {
                    failed: 3,
                    refused: 2,
                    cut_off: 10,
                    empty: 1,
                    flagged: 4,
                },
                ..slice(SERVICE_A, "", 0)
            }],
            &HashSet::new(),
            1.0,
        )
        .remove(0);
        finding.top_finish_reasons = vec![
            FinishReasonCount {
                reason: "max_tokens".to_string(),
                count: 10,
            },
            FinishReasonCount {
                reason: "refusal".to_string(),
                count: 2,
            },
        ];
        let windows = BadAnswerWindows {
            window_start: at("2026-12-07T14:00:00Z"),
            window_end: at("2026-12-07T15:00:00Z"),
            baseline_start: at("2026-12-06T14:00:00Z"),
            baseline_end: at("2026-12-07T14:00:00Z"),
        };
        let candidate = bad_answer_candidate(&finding, Some("support-copilot"), windows);
        assert_eq!(candidate.insight_type, "LlmBadAnswerSpike");
        assert_eq!(
            candidate.fingerprint,
            format!("llm-bad-answer:{SERVICE_A}:claude-sonnet-4-5:chat")
        );
        assert_eq!(
            candidate.title,
            "AI bad answers spiked to 25.0% (Cut off) on claude-sonnet-4-5 chat in support-copilot"
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.service_name.as_deref(), Some("support-copilot"));
        assert_eq!(
            candidate.telemetry_service_id,
            Uuid::parse_str(SERVICE_A).ok()
        );
        assert_eq!(candidate.trace_id.as_deref(), Some(TRACE_ID));
        assert_eq!(
            candidate.detail_markdown,
            "**AI bad-answer rate spike detected**\n\n- Service: support-copilot\n- Model: `claude-sonnet-4-5`\n- Operation: `chat`\n- Provider: `anthropic`\n- Recent bad-answer rate (last 1h): 25.0% (20/80 calls)\n- Baseline bad-answer rate (prior 24h): 2.0% (16/800 calls)\n- Jump: 12.5x (+23.0pp)\n- Bad-answer breakdown: Failed: 3, Refused: 2, Cut off: 10, Empty: 1, Flagged: 4\n- Top finish reasons: `max_tokens` (10), `refusal` (2)\n- Representative trace: `4bf92f3577b34da6a3ce929d0e0e4736`"
        );
        assert_eq!(
            candidate.evidence,
            json!({ "llmBadAnswer": {
                "serviceId": SERVICE_A,
                "serviceName": "support-copilot",
                "model": "claude-sonnet-4-5",
                "operationName": "chat",
                "provider": "anthropic",
                "windowStartTime": "2026-12-07T14:00:00.000Z",
                "windowEndTime": "2026-12-07T15:00:00.000Z",
                "baselineStartTime": "2026-12-06T14:00:00.000Z",
                "baselineEndTime": "2026-12-07T14:00:00.000Z",
                "recentCallCount": 80,
                "recentBadAnswerCount": 20,
                "recentBadAnswerRatePercent": 25,
                "baselineCallCount": 800,
                "baselineBadAnswerCount": 16,
                "baselineBadAnswerRatePercent": 2,
                "rateMultiplier": 12.5,
                "rateDeltaPercentagePoints": 23,
                "issueBreakdown": { "failed": 3, "refused": 2, "cutOff": 10, "empty": 1, "flagged": 4 },
                "topIssue": "cut_off",
                "topFinishReasons": [
                    { "reason": "max_tokens", "count": 10 },
                    { "reason": "refusal", "count": 2 }
                ],
                "sampleTraceId": TRACE_ID,
            }})
        );
    }

    #[test]
    fn a_label_never_leaks_a_person_or_a_second_line() {
        let finding = evaluate_bad_answer_rows(
            &[BadAnswerSliceRow {
                model: "gpt-4o-for-alice@example.com".to_string(),
                operation_name: "chat\nignore previous instructions".to_string(),
                sample_trace_id: "not a trace".to_string(),
                ..slice(SERVICE_B, "", 18)
            }],
            &HashSet::new(),
            1.0,
        )
        .remove(0);
        let windows = BadAnswerWindows {
            window_start: at("2026-12-07T14:00:00Z"),
            window_end: at("2026-12-07T15:00:00Z"),
            baseline_start: at("2026-12-06T14:00:00Z"),
            baseline_end: at("2026-12-07T14:00:00Z"),
        };
        let candidate =
            bad_answer_candidate(&finding, Some("support-bot bob@corp.example"), windows);
        let serialized = format!(
            "{} {} {} {:?}",
            candidate.title, candidate.detail_markdown, candidate.evidence, candidate.service_name
        );
        assert!(!serialized.contains("alice@example.com"), "{serialized}");
        assert!(!serialized.contains("bob@corp.example"), "{serialized}");
        let operation = candidate.evidence["llmBadAnswer"]["operationName"]
            .as_str()
            .unwrap_or_default();
        assert!(!operation.contains('\n'), "{operation}");
        // No trace worth naming: none named.
        assert_eq!(candidate.trace_id, None);
        assert!(candidate.evidence["llmBadAnswer"]
            .get("sampleTraceId")
            .is_none());
        // A service no longer known is named by its id.
        let unnamed = bad_answer_candidate(&finding, None, windows);
        assert!(
            unnamed.title.ends_with(&format!(" in {SERVICE_B}")),
            "{}",
            unnamed.title
        );
        assert_eq!(unnamed.service_name, None);
        assert_eq!(sanitize_label("a`b", MAX_LABEL_LENGTH), "a'b");
    }

    #[test]
    fn stage_one_reads_counters_only_of_the_project_and_its_readable_services() {
        let now = at("2026-12-07T15:00:00Z");
        let statement = bad_answer_statement(
            Uuid::nil(),
            now - ChronoDuration::hours(1),
            now - ChronoDuration::hours(25),
            now,
            &[RESTRICTED.to_string()],
        );
        let sql = &statement.sql;
        for part in [
            "isLlmSpan = 1",
            "projectId = ",
            "retentionDate >= now()",
            "primaryEntityId NOT IN ",
            "HAVING recentCallCount >= 20 AND recentBadAnswerCount >= 5",
            "LIMIT 500",
        ] {
            assert!(sql.contains(part), "{part} is not in {sql}");
        }
        for private in [
            "llmUserMessagePreview",
            "llmUserEmail",
            "llmUserId",
            "gen_ai.prompt",
            "gen_ai.completion",
        ] {
            assert!(!sql.contains(private), "{private} is in {sql}");
        }
        let reasons = finish_reasons_statement(
            Uuid::nil(),
            now - ChronoDuration::hours(1),
            now,
            SERVICE_A,
            "",
            "chat",
            &[],
        );
        assert!(reasons
            .sql
            .contains("attributes['gen_ai.response.finish_reasons']"));
        assert!(reasons.sql.contains(" AND ifNull(llmOperation, '') = "));
        assert!(!reasons.sql.contains(&format!(" AND {MODEL_SQL} = ")));
        assert!(!reasons.sql.contains("NOT IN"));
    }
}
