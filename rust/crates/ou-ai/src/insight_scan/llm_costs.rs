//! AI Insights' AI cost regressions (Node's `LlmCostRegressionDetector`): a service's model and
//! operation whose average cost, or tokens, per call or per conversation rose to 1.5 times its
//! own 24 hours before - or its week before, when the day had too few calls - naming the
//! deploy of the last two hours that may have done it.
//!
//! Each model call is counted once, as the Usage tab and the budgets count it (Node's
//! `LlmCountedCallsSql`): an agent run or a wrapper whose calls inside it report the tokens, or
//! the cost, does not count them again. A regression must clear floors as well as the multiple -
//! the hour's spend, the rise per call or per conversation in dollars or tokens, the calls on
//! both sides - so a rise of a hundredth of a cent is no finding. No prompt, answer,
//! conversation or person is read. Deterministic: no LLM.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::llm_calls::{
    compare_ascii, excluded_service_ids, is_valid_uuid, label_or_none, normalize_fingerprint_part,
    push_service_filter, query_settings, read_service_names, read_string_value, round_to,
    sanitize_label, to_non_negative_float, to_non_negative_int, CONVERSATION_KEY_SQL, MODEL_SQL,
};
use super::{
    clickhouse_time, restricted_service_ids, to_fixed, DetectorContext, InsightCandidate,
    InsightDetector, LLM_COST_REGRESSION, SEVERITY_HIGH, SEVERITY_MEDIUM,
};
use crate::recent_changes::ChangeFields;
use crate::suspect_commits::short_commit_sha;

/// The window a regression is looked for in (`LLM_COST_RECENT_WINDOW_HOURS`).
pub const LLM_COST_RECENT_WINDOW_HOURS: i64 = 1;
/// The baseline: the 24 hours before it (`LLM_COST_BASELINE_24H_WINDOW_HOURS`).
pub const LLM_COST_BASELINE_24H_WINDOW_HOURS: i64 = 24;
/// The baseline when the day had too few calls: the week before
/// (`LLM_COST_BASELINE_7D_WINDOW_DAYS`).
pub const LLM_COST_BASELINE_7D_WINDOW_DAYS: i64 = 7;
/// How far back a deploy is named (`LLM_COST_DEPLOY_LOOKBACK_HOURS`).
pub const LLM_COST_DEPLOY_LOOKBACK_HOURS: i64 = 2;

/// The multiple of the baseline that is a regression (`LLM_COST_MIN_MULTIPLIER`).
pub const LLM_COST_MIN_MULTIPLIER: f64 = 1.5;
/// The fewest calls in the window (`LLM_COST_MIN_RECENT_CALLS`).
pub const LLM_COST_MIN_RECENT_CALLS: u64 = 20;
/// The fewest calls in the baseline (`LLM_COST_MIN_BASELINE_CALLS`).
pub const LLM_COST_MIN_BASELINE_CALLS: u64 = 20;
/// The fewest conversations in the window (`LLM_COST_MIN_RECENT_CONVERSATIONS`).
pub const LLM_COST_MIN_RECENT_CONVERSATIONS: u64 = 10;
/// The fewest conversations in the baseline (`LLM_COST_MIN_BASELINE_CONVERSATIONS`).
pub const LLM_COST_MIN_BASELINE_CONVERSATIONS: u64 = 10;

/// The least the window must have cost (`LLM_COST_MIN_RECENT_TOTAL_COST_USD`).
pub const LLM_COST_MIN_RECENT_TOTAL_COST_USD: f64 = 0.5;
/// The least a call's average cost must rise by (`LLM_COST_MIN_AVG_COST_DELTA_PER_CALL_USD`).
pub const LLM_COST_MIN_AVG_COST_DELTA_PER_CALL_USD: f64 = 0.002;
/// The least a conversation's average cost must rise by
/// (`LLM_COST_MIN_AVG_COST_DELTA_PER_CONVERSATION_USD`).
pub const LLM_COST_MIN_AVG_COST_DELTA_PER_CONVERSATION_USD: f64 = 0.005;

/// The fewest tokens a call takes on average in a token regression
/// (`LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CALL`).
pub const LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CALL: f64 = 500.0;
/// The least a call's average tokens must rise by (`LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CALL`).
pub const LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CALL: f64 = 250.0;
/// The fewest tokens a conversation takes on average in a token regression
/// (`LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CONVERSATION`).
pub const LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CONVERSATION: f64 = 1000.0;
/// The least a conversation's average tokens must rise by
/// (`LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CONVERSATION`).
pub const LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CONVERSATION: f64 = 500.0;

/// Three times its baseline is High (`LLM_COST_HIGH_SEVERITY_MULTIPLIER`).
pub const LLM_COST_HIGH_SEVERITY_MULTIPLIER: f64 = 3.0;
/// Fifty dollars a day more is High (`LLM_COST_HIGH_SEVERITY_DAILY_INCREASE_USD`).
pub const LLM_COST_HIGH_SEVERITY_DAILY_INCREASE_USD: f64 = 50.0;

/// The most insights a scan files (`LLM_COST_MAX_INSIGHTS`).
pub const LLM_COST_MAX_INSIGHTS: usize = 5;
/// The most slices read (`LLM_COST_MAX_ROWS`).
pub const LLM_COST_MAX_ROWS: u32 = 500;
/// The most services whose week is read (`LLM_COST_MAX_7D_FALLBACK_SERVICES`).
pub const LLM_COST_MAX_7D_FALLBACK_SERVICES: usize = 25;
/// The most change events read for the deploys (`LLM_COST_MAX_CHANGES_READ`).
pub const LLM_COST_MAX_CHANGES_READ: u32 = 100;

/// The changes OneUptime made itself (`ChangeEventSource.OneUptimeAi`, `Runbook`): no deploy of
/// the service's own.
const OWN_CHANGE_SOURCES: [&str; 2] = ["oneuptime-ai", "runbook"];

/// The calls inside a wrapper are looked for from this long before the read's range (clock
/// skew, `LLM_CARRIER_WINDOW_BEFORE_MS`) ...
const CARRIER_WINDOW_BEFORE_MINUTES: i64 = 10;
/// ... to this long after it (a long run, `LLM_CARRIER_WINDOW_AFTER_MS`).
const CARRIER_WINDOW_AFTER_HOURS: i64 = 6;

/// The figures a call reports, as the tags they are hashed with: one row per figure under
/// `arrayJoin()` (`FIGURES_CARRIED_SQL`).
const FIGURES_CARRIED_SQL: &str = "arrayFilter(carriedTag -> carriedTag != '', [if((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0), 't', ''), if(llmCost > 0, 'c', '')])";
/// A call that reports tokens or a cost (`CARRIES_ANY_SQL`).
const CARRIES_ANY_SQL: &str =
    "((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0) OR llmCost > 0)";

/// What drove a regression (`LlmCostRegressionDriver`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostDriver {
    CostPerCall,
    TokensPerCall,
    CostPerConversation,
    TokensPerConversation,
}

impl CostDriver {
    /// As the evidence names it.
    pub fn as_str(self) -> &'static str {
        match self {
            CostDriver::CostPerCall => "cost_per_call",
            CostDriver::TokensPerCall => "tokens_per_call",
            CostDriver::CostPerConversation => "cost_per_conversation",
            CostDriver::TokensPerConversation => "tokens_per_conversation",
        }
    }

    /// As a person reads it.
    fn label(self) -> &'static str {
        match self {
            CostDriver::CostPerCall => "cost per call",
            CostDriver::TokensPerCall => "tokens per call",
            CostDriver::CostPerConversation => "cost per conversation",
            CostDriver::TokensPerConversation => "tokens per conversation",
        }
    }

    fn is_per_conversation(self) -> bool {
        matches!(
            self,
            CostDriver::CostPerConversation | CostDriver::TokensPerConversation
        )
    }
}

/// A window's counted calls (`LlmCostWindowMetrics`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CostWindowMetrics {
    pub call_count: u64,
    pub conversation_count: u64,
    pub total_cost_usd: f64,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl CostWindowMetrics {
    /// `normalizeWindowMetrics`: no negative figure, and the tokens in and out when no total
    /// was reported.
    fn normalized(&self) -> Self {
        let cost = if self.total_cost_usd.is_finite() && self.total_cost_usd > 0.0 {
            self.total_cost_usd
        } else {
            0.0
        };
        Self {
            total_cost_usd: cost,
            total_tokens: if self.total_tokens > 0 {
                self.total_tokens
            } else {
                self.input_tokens + self.output_tokens
            },
            ..*self
        }
    }
}

/// One service's model and operation (`LlmCostSliceRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostSliceRow {
    pub service_id: String,
    pub model: String,
    pub operation_name: String,
    pub provider: String,
    pub recent: CostWindowMetrics,
    pub baseline_24h: CostWindowMetrics,
    pub baseline_7d: Option<CostWindowMetrics>,
}

/// One slice's week before the window (`LlmCostBaselineRow`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostBaselineRow {
    pub service_id: String,
    pub model: String,
    pub operation_name: String,
    pub baseline: CostWindowMetrics,
}

/// The deploy a regression may come from (`LlmCostDeployContext`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CostDeployContext {
    pub change_id: String,
    pub change_time: String,
    pub version: Option<String>,
    pub commit_sha: Option<String>,
}

/// `LlmCostRegressionDecision`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostRegressionDecision {
    pub is_regression: bool,
    pub regression_driver: Option<CostDriver>,
    pub driver_multiplier: f64,
    /// Whether the week stood in for the day.
    pub used_7d: bool,
    pub baseline: CostWindowMetrics,
    pub recent_avg_cost_per_call_usd: f64,
    pub baseline_avg_cost_per_call_usd: f64,
    pub cost_per_call_multiplier: f64,
    pub recent_avg_tokens_per_call: f64,
    pub baseline_avg_tokens_per_call: f64,
    pub tokens_per_call_multiplier: f64,
    pub recent_avg_input_tokens_per_call: f64,
    pub recent_avg_output_tokens_per_call: f64,
    pub baseline_avg_input_tokens_per_call: f64,
    pub baseline_avg_output_tokens_per_call: f64,
    pub recent_avg_cost_per_conversation_usd: Option<f64>,
    pub baseline_avg_cost_per_conversation_usd: Option<f64>,
    pub cost_per_conversation_multiplier: Option<f64>,
    pub recent_avg_tokens_per_conversation: Option<f64>,
    pub baseline_avg_tokens_per_conversation: Option<f64>,
    pub tokens_per_conversation_multiplier: Option<f64>,
    pub estimated_daily_cost_increase_usd: Option<f64>,
    pub cost_increase_percent: Option<f64>,
    pub severity: &'static str,
}

/// A slice whose cost regressed (`LlmCostRegressionFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct CostRegressionFinding {
    pub row: CostSliceRow,
    pub decision: CostRegressionDecision,
    pub deploy: Option<CostDeployContext>,
}

/// `sliceKey`: a slice's service, model and operation, lower case.
fn slice_key(service_id: &str, model: &str, operation_name: &str) -> String {
    format!(
        "{}\u{0}{}\u{0}{}",
        js::trim(service_id).to_lowercase(),
        js::trim(model).to_lowercase(),
        js::trim(operation_name).to_lowercase()
    )
}

/// `formatUsd`: dollars, to the cent from a dollar, else to four decimals, else five.
pub fn format_usd(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "$0.00".to_string();
    }
    if value >= 1.0 {
        return format!("${}", to_fixed(value, 2));
    }
    if value >= 0.01 {
        return format!("${}", to_fixed(value, 4));
    }
    format!("${}", to_fixed(value, 5))
}

/// `buildFingerprint`: one insight per service, model and operation.
pub fn cost_regression_fingerprint(
    service_id: &str,
    model: Option<&str>,
    operation_name: Option<&str>,
) -> String {
    format!(
        "llm-cost-regression:{}:{}:{}",
        js::trim(service_id).to_lowercase(),
        normalize_fingerprint_part(model.unwrap_or_default(), "any"),
        normalize_fingerprint_part(operation_name.unwrap_or_default(), "any")
    )
}

/// `needsSevenDayBaseline`: a slice with calls, or conversations, enough in the window but too
/// few in the day before.
pub fn needs_seven_day_baseline(row: &CostSliceRow) -> bool {
    let recent = row.recent.normalized();
    let day = row.baseline_24h.normalized();
    (recent.call_count >= LLM_COST_MIN_RECENT_CALLS && day.call_count < LLM_COST_MIN_BASELINE_CALLS)
        || (recent.conversation_count >= LLM_COST_MIN_RECENT_CONVERSATIONS
            && day.conversation_count < LLM_COST_MIN_BASELINE_CONVERSATIONS)
}

/// `attachSevenDayBaselines`: each slice with its week, when one was read.
pub fn attach_seven_day_baselines(
    rows: &[CostSliceRow],
    baselines: &[CostBaselineRow],
) -> Vec<CostSliceRow> {
    let by_key: HashMap<String, CostWindowMetrics> = baselines
        .iter()
        .map(|item| {
            (
                slice_key(&item.service_id, &item.model, &item.operation_name),
                item.baseline,
            )
        })
        .collect();
    rows.iter()
        .map(|row| {
            let mut row = row.clone();
            if let Some(week) =
                by_key.get(&slice_key(&row.service_id, &row.model, &row.operation_name))
            {
                row.baseline_7d = Some(*week);
            }
            row
        })
        .collect()
}

/// `evaluateCostRegression`: the averages per call and per conversation, in dollars and
/// tokens, against the day before - the week before for a figure the day had too few calls
/// or conversations of - each a regression when it rose to 1.5 times its baseline (times the
/// detector's tuning) and cleared its floors. A rise in dollars wins over one in tokens, and
/// of each the bigger multiple.
pub fn evaluate_cost_regression(
    recent: &CostWindowMetrics,
    baseline_24h: &CostWindowMetrics,
    baseline_7d: Option<&CostWindowMetrics>,
    sensitivity_multiplier: f64,
) -> CostRegressionDecision {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let min_multiplier = LLM_COST_MIN_MULTIPLIER * sensitivity;
    let recent = recent.normalized();
    let day = baseline_24h.normalized();
    let week = baseline_7d.map(CostWindowMetrics::normalized);

    let use_7d_for_calls = day.call_count < LLM_COST_MIN_BASELINE_CALLS
        && week.is_some_and(|week| week.call_count >= LLM_COST_MIN_BASELINE_CALLS);
    let use_7d_for_conversations = day.conversation_count < LLM_COST_MIN_BASELINE_CONVERSATIONS
        && week.is_some_and(|week| week.conversation_count >= LLM_COST_MIN_BASELINE_CONVERSATIONS);
    let call_baseline = match week {
        Some(week) if use_7d_for_calls => week,
        _ => day,
    };
    let conversation_baseline = match week {
        Some(week) if use_7d_for_conversations => week,
        _ => day,
    };

    let per = |total: f64, count: u64, decimals: i32| {
        if count > 0 {
            round_to(total / count as f64, decimals)
        } else {
            0.0
        }
    };
    let multiple = |recent: f64, baseline: f64| {
        if baseline > 0.0 {
            round_to(recent / baseline, 4)
        } else {
            0.0
        }
    };

    let recent_avg_cost_per_call_usd = per(recent.total_cost_usd, recent.call_count, 6);
    let baseline_avg_cost_per_call_usd =
        per(call_baseline.total_cost_usd, call_baseline.call_count, 6);
    let cost_per_call_multiplier =
        multiple(recent_avg_cost_per_call_usd, baseline_avg_cost_per_call_usd);
    let recent_avg_tokens_per_call = per(recent.total_tokens as f64, recent.call_count, 2);
    let baseline_avg_tokens_per_call = per(
        call_baseline.total_tokens as f64,
        call_baseline.call_count,
        2,
    );
    let tokens_per_call_multiplier =
        multiple(recent_avg_tokens_per_call, baseline_avg_tokens_per_call);
    let recent_avg_input_tokens_per_call = per(recent.input_tokens as f64, recent.call_count, 2);
    let recent_avg_output_tokens_per_call = per(recent.output_tokens as f64, recent.call_count, 2);
    let baseline_avg_input_tokens_per_call = per(
        call_baseline.input_tokens as f64,
        call_baseline.call_count,
        2,
    );
    let baseline_avg_output_tokens_per_call = per(
        call_baseline.output_tokens as f64,
        call_baseline.call_count,
        2,
    );

    let has_conversations =
        recent.conversation_count > 0 && conversation_baseline.conversation_count > 0;
    let per_conversation = |total: f64, count: u64, decimals: i32| {
        has_conversations.then(|| round_to(total / count as f64, decimals))
    };
    let multiple_of = |recent: Option<f64>, baseline: Option<f64>| match (recent, baseline) {
        (Some(recent), Some(baseline)) if baseline > 0.0 => Some(round_to(recent / baseline, 4)),
        _ => None,
    };
    let recent_avg_cost_per_conversation_usd =
        per_conversation(recent.total_cost_usd, recent.conversation_count, 6);
    let baseline_avg_cost_per_conversation_usd = per_conversation(
        conversation_baseline.total_cost_usd,
        conversation_baseline.conversation_count,
        6,
    );
    let cost_per_conversation_multiplier = multiple_of(
        recent_avg_cost_per_conversation_usd,
        baseline_avg_cost_per_conversation_usd,
    );
    let recent_avg_tokens_per_conversation =
        per_conversation(recent.total_tokens as f64, recent.conversation_count, 2);
    let baseline_avg_tokens_per_conversation = per_conversation(
        conversation_baseline.total_tokens as f64,
        conversation_baseline.conversation_count,
        2,
    );
    let tokens_per_conversation_multiplier = multiple_of(
        recent_avg_tokens_per_conversation,
        baseline_avg_tokens_per_conversation,
    );

    let calls_enough = recent.call_count >= LLM_COST_MIN_RECENT_CALLS
        && call_baseline.call_count >= LLM_COST_MIN_BASELINE_CALLS;
    let conversations_enough = recent.conversation_count >= LLM_COST_MIN_RECENT_CONVERSATIONS
        && conversation_baseline.conversation_count >= LLM_COST_MIN_BASELINE_CONVERSATIONS;
    let cost_per_call_ok = calls_enough
        && baseline_avg_cost_per_call_usd > 0.0
        && recent.total_cost_usd >= LLM_COST_MIN_RECENT_TOTAL_COST_USD
        && recent_avg_cost_per_call_usd - baseline_avg_cost_per_call_usd
            >= LLM_COST_MIN_AVG_COST_DELTA_PER_CALL_USD
        && cost_per_call_multiplier >= min_multiplier;
    let cost_per_conversation_ok = conversations_enough
        && match (
            recent_avg_cost_per_conversation_usd,
            baseline_avg_cost_per_conversation_usd,
            cost_per_conversation_multiplier,
        ) {
            (Some(recent_avg), Some(baseline_avg), Some(multiplier)) => {
                baseline_avg > 0.0
                    && recent.total_cost_usd >= LLM_COST_MIN_RECENT_TOTAL_COST_USD
                    && recent_avg - baseline_avg >= LLM_COST_MIN_AVG_COST_DELTA_PER_CONVERSATION_USD
                    && multiplier >= min_multiplier
            }
            _ => false,
        };
    let tokens_per_call_ok = calls_enough
        && baseline_avg_tokens_per_call > 0.0
        && recent_avg_tokens_per_call >= LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CALL
        && recent_avg_tokens_per_call - baseline_avg_tokens_per_call
            >= LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CALL
        && tokens_per_call_multiplier >= min_multiplier;
    let tokens_per_conversation_ok = conversations_enough
        && match (
            recent_avg_tokens_per_conversation,
            baseline_avg_tokens_per_conversation,
            tokens_per_conversation_multiplier,
        ) {
            (Some(recent_avg), Some(baseline_avg), Some(multiplier)) => {
                baseline_avg > 0.0
                    && recent_avg >= LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CONVERSATION
                    && recent_avg - baseline_avg >= LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CONVERSATION
                    && multiplier >= min_multiplier
            }
            _ => false,
        };

    // A rise in dollars wins over one in tokens.
    let (regression_driver, driver_multiplier) = if cost_per_call_ok || cost_per_conversation_ok {
        let conversation = if cost_per_conversation_ok {
            cost_per_conversation_multiplier.unwrap_or(0.0)
        } else {
            0.0
        };
        let call = if cost_per_call_ok {
            cost_per_call_multiplier
        } else {
            0.0
        };
        if conversation > call {
            (Some(CostDriver::CostPerConversation), conversation)
        } else {
            (Some(CostDriver::CostPerCall), call)
        }
    } else if tokens_per_call_ok || tokens_per_conversation_ok {
        let conversation = if tokens_per_conversation_ok {
            tokens_per_conversation_multiplier.unwrap_or(0.0)
        } else {
            0.0
        };
        let call = if tokens_per_call_ok {
            tokens_per_call_multiplier
        } else {
            0.0
        };
        if conversation > call {
            (Some(CostDriver::TokensPerConversation), conversation)
        } else {
            (Some(CostDriver::TokensPerCall), call)
        }
    } else {
        (None, 0.0)
    };

    let is_per_conversation = regression_driver.is_some_and(CostDriver::is_per_conversation);
    let used_7d = if is_per_conversation {
        use_7d_for_conversations
    } else {
        use_7d_for_calls
    };
    let baseline = if is_per_conversation {
        conversation_baseline
    } else {
        call_baseline
    };

    let mut estimated_daily_cost_increase_usd = None;
    if recent.total_cost_usd > 0.0 {
        let mut extra = 0.0;
        if let (true, Some(baseline_avg)) =
            (is_per_conversation, baseline_avg_cost_per_conversation_usd)
        {
            extra =
                (recent.total_cost_usd - baseline_avg * recent.conversation_count as f64).max(0.0);
        } else if baseline_avg_cost_per_call_usd > 0.0 {
            extra = (recent.total_cost_usd
                - baseline_avg_cost_per_call_usd * recent.call_count as f64)
                .max(0.0);
        }
        if extra > 0.0 {
            estimated_daily_cost_increase_usd = Some(round_to(
                extra * (24.0 / LLM_COST_RECENT_WINDOW_HOURS as f64),
                2,
            ));
        }
    }
    let cost_increase_percent =
        (driver_multiplier > 1.0).then(|| round_to((driver_multiplier - 1.0) * 100.0, 2));
    let severity = if driver_multiplier >= LLM_COST_HIGH_SEVERITY_MULTIPLIER
        || estimated_daily_cost_increase_usd
            .is_some_and(|daily| daily >= LLM_COST_HIGH_SEVERITY_DAILY_INCREASE_USD)
    {
        SEVERITY_HIGH
    } else {
        SEVERITY_MEDIUM
    };

    CostRegressionDecision {
        is_regression: regression_driver.is_some(),
        regression_driver,
        driver_multiplier,
        used_7d,
        baseline,
        recent_avg_cost_per_call_usd,
        baseline_avg_cost_per_call_usd,
        cost_per_call_multiplier,
        recent_avg_tokens_per_call,
        baseline_avg_tokens_per_call,
        tokens_per_call_multiplier,
        recent_avg_input_tokens_per_call,
        recent_avg_output_tokens_per_call,
        baseline_avg_input_tokens_per_call,
        baseline_avg_output_tokens_per_call,
        recent_avg_cost_per_conversation_usd,
        baseline_avg_cost_per_conversation_usd,
        cost_per_conversation_multiplier,
        recent_avg_tokens_per_conversation,
        baseline_avg_tokens_per_conversation,
        tokens_per_conversation_multiplier,
        estimated_daily_cost_increase_usd,
        cost_increase_percent,
        severity,
    }
}

/// `evaluateRows`: the slices that regressed, of the services a person may read about - the
/// most dollars a day more first, then the biggest multiple, the window's spend, the
/// fingerprint - at most [`LLM_COST_MAX_INSIGHTS`].
pub fn evaluate_cost_rows(
    rows: &[CostSliceRow],
    restricted_service_ids: &HashSet<String>,
    sensitivity_multiplier: f64,
    deploys_by_service_id: &HashMap<String, CostDeployContext>,
) -> Vec<CostRegressionFinding> {
    let mut findings: Vec<CostRegressionFinding> = rows
        .iter()
        .filter_map(|row| {
            let service = js::trim(&row.service_id).to_lowercase();
            if service.is_empty() || restricted_service_ids.contains(&service) {
                return None;
            }
            let decision = evaluate_cost_regression(
                &row.recent,
                &row.baseline_24h,
                row.baseline_7d.as_ref(),
                sensitivity_multiplier,
            );
            decision.is_regression.then(|| CostRegressionFinding {
                row: row.clone(),
                decision,
                deploy: deploys_by_service_id.get(&service).cloned(),
            })
        })
        .collect();
    let daily = |finding: &CostRegressionFinding| {
        finding
            .decision
            .estimated_daily_cost_increase_usd
            .unwrap_or(0.0)
    };
    findings.sort_by(|a, b| {
        daily(b)
            .total_cmp(&daily(a))
            .then_with(|| {
                b.decision
                    .driver_multiplier
                    .total_cmp(&a.decision.driver_multiplier)
            })
            .then_with(|| {
                b.row
                    .recent
                    .total_cost_usd
                    .total_cmp(&a.row.recent.total_cost_usd)
            })
            .then_with(|| {
                compare_ascii(
                    &cost_regression_fingerprint(
                        &a.row.service_id,
                        Some(&a.row.model),
                        Some(&a.row.operation_name),
                    ),
                    &cost_regression_fingerprint(
                        &b.row.service_id,
                        Some(&b.row.model),
                        Some(&b.row.operation_name),
                    ),
                )
            })
    });
    findings.truncate(LLM_COST_MAX_INSIGHTS);
    findings
}

fn window_metrics(raw: &Value, prefix: &str) -> CostWindowMetrics {
    let count = |key: &str| to_non_negative_int(raw.get(format!("{prefix}{key}").as_str()));
    CostWindowMetrics {
        call_count: count("CallCount"),
        conversation_count: count("ConversationCount"),
        total_cost_usd: to_non_negative_float(raw.get(format!("{prefix}TotalCostUsd").as_str())),
        total_tokens: count("TotalTokens"),
        input_tokens: count("InputTokens"),
        output_tokens: count("OutputTokens"),
    }
}

/// `readSliceRow`.
pub fn read_cost_slice_row(raw: &Value) -> CostSliceRow {
    CostSliceRow {
        service_id: read_string_value(raw.get("serviceId")),
        model: read_string_value(raw.get("model")),
        operation_name: read_string_value(raw.get("operationName")),
        provider: read_string_value(raw.get("provider")),
        recent: window_metrics(raw, "recent"),
        baseline_24h: window_metrics(raw, "baseline"),
        baseline_7d: None,
    }
}

/// `readBaselineRow`.
pub fn read_cost_baseline_row(raw: &Value) -> CostBaselineRow {
    CostBaselineRow {
        service_id: read_string_value(raw.get("serviceId")),
        model: read_string_value(raw.get("model")),
        operation_name: read_string_value(raw.get("operationName")),
        baseline: window_metrics(raw, "baseline"),
    }
}

/// What the calls one read adds up are narrowed to (`LlmCountedCallsScope`).
#[derive(Debug, Clone, Copy)]
pub struct CountedCallsScope<'a> {
    pub project_id: Uuid,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub service_ids: &'a [String],
    pub excluded_service_ids: &'a [String],
}

fn push_time(statement: &mut Statement, at: DateTime<Utc>) {
    statement.push_param(ChParamType::DateTime64, clickhouse_time(at));
}

/// ` WHERE` over the scope's AI calls that report a figure, from a little before its range to a
/// while after it (`appendCarrierWhere`).
fn push_carrier_where(statement: &mut Statement, scope: &CountedCallsScope<'_>) {
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, scope.project_id.to_string());
    statement.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    push_time(
        statement,
        scope.start - ChronoDuration::minutes(CARRIER_WINDOW_BEFORE_MINUTES),
    );
    statement.push_sql(" AND startTime <= ");
    push_time(
        statement,
        scope.end + ChronoDuration::hours(CARRIER_WINDOW_AFTER_HOURS),
    );
    statement.push_sql(" AND retentionDate >= now()");
    push_service_filter(statement, scope.service_ids, scope.excluded_service_ids);
    statement.push_sql(&format!(" AND {CARRIES_ANY_SQL}"));
}

/// Whether a row's figure (`tag`: `t` for the tokens, `c` for the cost) is the calls' inside
/// it: a direct child call reports it, or it is an agent run that a call - not a run -
/// reporting it starts inside, in the same trace (`LlmCountedCallsSql.buildCoveredCondition`).
pub fn push_covered_condition(statement: &mut Statement, scope: &CountedCallsScope<'_>, tag: char) {
    statement.push_sql(&format!(
        "(cityHash64(traceId, spanId, '{tag}') IN (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin({FIGURES_CARRIED_SQL})) FROM SpanItemV3"
    ));
    push_carrier_where(statement, scope);
    statement.push_sql(&format!(
        " AND ifNull(parentSpanId, '') != '' AND ifNull(parentSpanId, '') != spanId) OR (llmCallKind = 'agent' AND cityHash64(traceId, spanId, '{tag}') IN (SELECT cityHash64(runTraceId, runSpanId, runFigure) FROM (SELECT cityHash64(traceId) AS innerTraceHash, startTimeUnixNano AS innerStart, arrayJoin({FIGURES_CARRIED_SQL}) AS innerFigure FROM SpanItemV3"
    ));
    push_carrier_where(statement, scope);
    statement.push_sql(
        " AND llmCallKind != 'agent' AND cityHash64(traceId) IN (SELECT cityHash64(traceId) FROM SpanItemV3",
    );
    push_carrier_where(statement, scope);
    statement.push_sql(&format!(
        " AND llmCallKind = 'agent')) AS innerCall INNER JOIN (SELECT cityHash64(traceId) AS runTraceHash, traceId AS runTraceId, spanId AS runSpanId, startTimeUnixNano AS runStart, endTimeUnixNano AS runEnd, arrayJoin({FIGURES_CARRIED_SQL}) AS runFigure FROM SpanItemV3"
    ));
    push_carrier_where(statement, scope);
    statement.push_sql(
        " AND llmCallKind = 'agent') AS agentRun ON innerCall.innerTraceHash = agentRun.runTraceHash AND innerCall.innerFigure = agentRun.runFigure WHERE innerCall.innerStart >= agentRun.runStart AND innerCall.innerStart <= agentRun.runEnd)))",
    );
}

/// `appendCountedCallsSubquery`: ` FROM` the scope's calls that report a figure, each with the
/// tokens and cost it counts - none of a figure the calls inside it report - and whether it
/// is a call of its own.
fn push_counted_calls(statement: &mut Statement, scope: &CountedCallsScope<'_>) {
    statement.push_sql(&format!(
        "FROM (SELECT toString(primaryEntityId) AS serviceId, {MODEL_SQL} AS model, \
         ifNull(llmOperation, '') AS operationName, ifNull(llmSystem, '') AS provider, \
         startTime, {CONVERSATION_KEY_SQL} AS conversationKey, \
         if(tokensCovered, 0, if(llmTotalTokens > 0, llmTotalTokens, llmInputTokens + llmOutputTokens)) AS countedTotalTokens, \
         if(tokensCovered, 0, llmInputTokens) AS countedInputTokens, \
         if(tokensCovered, 0, llmOutputTokens) AS countedOutputTokens, \
         if(costCovered, 0, llmCost) AS countedCost, \
         if(llmCallKind = 'agent' AND (tokensCovered = 1 OR costCovered = 1), 0, if(tokensCovered = 1 AND costCovered = 1, 0, 1)) AS isCountedCall \
         FROM (SELECT primaryEntityId, llmRequestModel, llmResponseModel, llmOperation, llmSystem, \
         startTime, traceId, llmConversationId, llmCallKind, llmInputTokens, llmOutputTokens, \
         llmTotalTokens, llmCost, \
         if(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0, "
    ));
    push_covered_condition(statement, scope, 't');
    statement.push_sql(", 0) AS tokensCovered, if(llmCost > 0, ");
    push_covered_condition(statement, scope, 'c');
    statement.push_sql(", 0) AS costCovered FROM SpanItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, scope.project_id.to_string());
    statement.push_sql(
        " AND isLlmSpan = 1 AND (llmCost > 0 OR llmTotalTokens > 0 OR llmInputTokens > 0 OR llmOutputTokens > 0) AND startTime >= ",
    );
    push_time(statement, scope.start);
    statement.push_sql(" AND startTime < ");
    push_time(statement, scope.end);
    statement.push_sql(" AND retentionDate >= now()");
    push_service_filter(statement, scope.service_ids, scope.excluded_service_ids);
    statement.push_sql("))");
}

/// `buildRecentAnd24hStatement`: stage one - each slice's counted calls, conversations, cost
/// and tokens in the window and in the day before it, in one pass.
pub fn recent_and_24h_statement(
    project_id: Uuid,
    recent_start: DateTime<Utc>,
    baseline_start: DateTime<Utc>,
    now: DateTime<Utc>,
    excluded_service_ids: &[String],
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT serviceId, model, operationName, anyIf(provider, provider != '') AS provider, ",
    );
    for (window, comparison) in [("recent", ">="), ("baseline", "<")] {
        for (aggregate, column, alias, counted, last) in [
            ("countIf(", "", "CallCount", true, false),
            (
                "uniqIf(conversationKey, ",
                "",
                "ConversationCount",
                true,
                false,
            ),
            ("sumIf(", "countedCost, ", "TotalCostUsd", false, false),
            (
                "sumIf(",
                "countedTotalTokens, ",
                "TotalTokens",
                false,
                false,
            ),
            (
                "sumIf(",
                "countedInputTokens, ",
                "InputTokens",
                false,
                false,
            ),
            (
                "sumIf(",
                "countedOutputTokens, ",
                "OutputTokens",
                false,
                true,
            ),
        ] {
            statement.push_sql(&format!("{aggregate}{column}startTime {comparison} "));
            push_time(&mut statement, recent_start);
            statement.push_sql(&format!(
                "{}) AS {window}{alias}{}",
                if counted { " AND isCountedCall" } else { "" },
                if last && window == "baseline" {
                    " "
                } else {
                    ", "
                }
            ));
        }
    }
    push_counted_calls(
        &mut statement,
        &CountedCallsScope {
            project_id,
            start: baseline_start,
            end: now,
            service_ids: &[],
            excluded_service_ids,
        },
    );
    statement.push_sql(&format!(
        " GROUP BY serviceId, model, operationName \
         HAVING recentCallCount >= {LLM_COST_MIN_RECENT_CALLS} OR recentConversationCount >= {LLM_COST_MIN_RECENT_CONVERSATIONS} \
         ORDER BY recentTotalCostUsd DESC, recentTotalTokens DESC, serviceId ASC, model ASC, operationName ASC \
         LIMIT {LLM_COST_MAX_ROWS}"
    ));
    statement
}

/// `buildSevenDayBaselineStatement`: stage 1b - the week before the window, of the services
/// whose day had too few calls only.
pub fn seven_day_baseline_statement(
    project_id: Uuid,
    baseline_start: DateTime<Utc>,
    baseline_end: DateTime<Utc>,
    service_ids: &[String],
    excluded_service_ids: &[String],
) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT serviceId, model, operationName, countIf(isCountedCall) AS baselineCallCount, \
         uniqIf(conversationKey, isCountedCall) AS baselineConversationCount, \
         sum(countedCost) AS baselineTotalCostUsd, sum(countedTotalTokens) AS baselineTotalTokens, \
         sum(countedInputTokens) AS baselineInputTokens, \
         sum(countedOutputTokens) AS baselineOutputTokens ",
    );
    push_counted_calls(
        &mut statement,
        &CountedCallsScope {
            project_id,
            start: baseline_start,
            end: baseline_end,
            service_ids,
            excluded_service_ids,
        },
    );
    statement.push_sql(&format!(
        " GROUP BY serviceId, model, operationName \
         HAVING baselineCallCount >= {LLM_COST_MIN_BASELINE_CALLS} OR baselineConversationCount >= {LLM_COST_MIN_BASELINE_CONVERSATIONS} \
         LIMIT {LLM_COST_MAX_ROWS}"
    ));
    statement
}

/// One change event, as the deploys are picked from (`RecordedChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostChange {
    pub id: String,
    pub time: DateTime<Utc>,
    /// The service it is of, as recorded.
    pub service_id: Option<String>,
    pub fields: ChangeFields,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `selectLatestDeploysByService`: each service's latest change that OneUptime did not make
/// itself, by the service's id in lower case.
pub fn select_latest_deploys_by_service(
    changes: &[CostChange],
) -> HashMap<String, CostDeployContext> {
    let mut latest: HashMap<String, (DateTime<Utc>, CostDeployContext)> = HashMap::new();
    for change in changes {
        let Some(service_id) = change.service_id.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        if OWN_CHANGE_SOURCES.contains(&change.fields.source.as_deref().unwrap_or_default()) {
            continue;
        }
        let key = js::trim(service_id).to_lowercase();
        if latest
            .get(&key)
            .is_some_and(|(time, _)| *time >= change.time)
        {
            continue;
        }
        let version = change
            .fields
            .version
            .as_deref()
            .filter(|version| !version.is_empty())
            .map(|version| sanitize_label(version, 60))
            .filter(|version| !version.is_empty());
        let commit_sha = change
            .fields
            .commit_sha
            .as_deref()
            .filter(|sha| !sha.is_empty())
            .map(short_commit_sha);
        latest.insert(
            key,
            (
                change.time,
                CostDeployContext {
                    change_id: change.id.clone(),
                    change_time: iso(change.time),
                    version,
                    commit_sha,
                },
            ),
        );
    }
    latest
        .into_iter()
        .map(|(key, (_, deploy))| (key, deploy))
        .collect()
}

/// The windows an insight names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostWindows {
    pub window_start: DateTime<Utc>,
    pub window_end: DateTime<Utc>,
    pub baseline_24h_start: DateTime<Utc>,
    pub baseline_7d_start: DateTime<Utc>,
}

struct CostRegressionLabels<'a> {
    service_id: &'a str,
    safe_service_name: Option<&'a str>,
    service_label: &'a str,
    safe_model: Option<&'a str>,
    safe_operation: Option<&'a str>,
    safe_provider: Option<&'a str>,
    driver_label: &'a str,
    baseline_window_label: &'a str,
    baseline_kind: &'static str,
    baseline_start: DateTime<Utc>,
}

fn cost_regression_detail_markdown(
    finding: &CostRegressionFinding,
    labels: &CostRegressionLabels<'_>,
) -> String {
    let row = &finding.row;
    let decision = &finding.decision;
    let deploy = finding.deploy.as_ref();
    let mut lines = vec![
        "**AI cost / token regression detected**".to_string(),
        String::new(),
        format!("- Service: {}", labels.service_label),
    ];
    if let Some(model) = labels.safe_model {
        lines.push(format!("- Model: `{model}`"));
    }
    if let Some(operation) = labels.safe_operation {
        lines.push(format!("- Operation: `{operation}`"));
    }
    if let Some(provider) = labels.safe_provider {
        lines.push(format!("- Provider: `{provider}`"));
    }
    lines.push(format!(
        "- Regression driver: {} ({}x vs {} baseline)",
        labels.driver_label,
        to_fixed(decision.driver_multiplier, 1),
        labels.baseline_window_label
    ));
    lines.push(format!(
        "- Avg cost per call: {} vs {} ({}x) across {} recent calls ({} baseline)",
        format_usd(decision.recent_avg_cost_per_call_usd),
        format_usd(decision.baseline_avg_cost_per_call_usd),
        to_fixed(decision.cost_per_call_multiplier, 1),
        row.recent.call_count,
        decision.baseline.call_count
    ));
    lines.push(format!(
        "- Avg tokens per call: {} ({} in / {} out) vs {} baseline ({}x)",
        to_fixed(decision.recent_avg_tokens_per_call, 0),
        to_fixed(decision.recent_avg_input_tokens_per_call, 0),
        to_fixed(decision.recent_avg_output_tokens_per_call, 0),
        to_fixed(decision.baseline_avg_tokens_per_call, 0),
        to_fixed(decision.tokens_per_call_multiplier, 1)
    ));
    if let (Some(recent_avg), Some(baseline_avg), Some(multiplier)) = (
        decision.recent_avg_cost_per_conversation_usd,
        decision.baseline_avg_cost_per_conversation_usd,
        decision.cost_per_conversation_multiplier,
    ) {
        lines.push(format!(
            "- Avg cost per conversation: {} vs {} ({}x) across {} recent conversations",
            format_usd(recent_avg),
            format_usd(baseline_avg),
            to_fixed(multiplier, 1),
            row.recent.conversation_count
        ));
    }
    if let (Some(recent_avg), Some(baseline_avg), Some(multiplier)) = (
        decision.recent_avg_tokens_per_conversation,
        decision.baseline_avg_tokens_per_conversation,
        decision.tokens_per_conversation_multiplier,
    ) {
        lines.push(format!(
            "- Avg tokens per conversation: {} vs {} ({}x)",
            to_fixed(recent_avg, 0),
            to_fixed(baseline_avg, 0),
            to_fixed(multiplier, 1)
        ));
    }
    if row.recent.total_cost_usd > 0.0 {
        lines.push(format!(
            "- Recent total spend (last {LLM_COST_RECENT_WINDOW_HOURS}h): {}{}",
            format_usd(row.recent.total_cost_usd),
            decision
                .estimated_daily_cost_increase_usd
                .map(|daily| format!(" (est. +{}/day above baseline)", format_usd(daily)))
                .unwrap_or_default()
        ));
    }
    if let Some(deploy) = deploy {
        lines.push(format!(
            "- Recent deploy: {}{} at {}",
            deploy
                .version
                .as_deref()
                .map(|version| format!("`{version}`"))
                .unwrap_or_else(|| format!("change `{}`", deploy.change_id)),
            deploy
                .commit_sha
                .as_deref()
                .map(|sha| format!(" (commit `{sha}`)"))
                .unwrap_or_default(),
            deploy.change_time
        ));
    }
    lines.join("\n")
}

fn cost_regression_evidence_map(
    finding: &CostRegressionFinding,
    labels: &CostRegressionLabels<'_>,
    windows: CostWindows,
) -> Map<String, Value> {
    let row = &finding.row;
    let decision = &finding.decision;
    let number = ou_telemetry::inventory::js::js_number_value;
    let mut evidence = Map::new();
    if !labels.service_id.is_empty() {
        evidence.insert("serviceId".to_string(), json!(labels.service_id));
    }
    for (key, value) in [
        ("serviceName", labels.safe_service_name),
        ("model", labels.safe_model),
        ("operationName", labels.safe_operation),
        ("provider", labels.safe_provider),
    ] {
        if let Some(value) = value {
            evidence.insert(key.to_string(), json!(value));
        }
    }
    evidence.insert(
        "regressionDriver".to_string(),
        json!(decision
            .regression_driver
            .map_or("cost_per_call", CostDriver::as_str)),
    );
    evidence.insert("baselineKind".to_string(), json!(labels.baseline_kind));
    evidence.insert(
        "windowStartTime".to_string(),
        json!(iso(windows.window_start)),
    );
    evidence.insert("windowEndTime".to_string(), json!(iso(windows.window_end)));
    evidence.insert(
        "baselineStartTime".to_string(),
        json!(iso(labels.baseline_start)),
    );
    evidence.insert(
        "baselineEndTime".to_string(),
        json!(iso(windows.window_start)),
    );
    evidence.insert("recentCallCount".to_string(), json!(row.recent.call_count));
    evidence.insert(
        "baselineCallCount".to_string(),
        json!(decision.baseline.call_count),
    );
    if row.recent.conversation_count > 0 {
        evidence.insert(
            "recentConversationCount".to_string(),
            json!(row.recent.conversation_count),
        );
    }
    if decision.baseline.conversation_count > 0 {
        evidence.insert(
            "baselineConversationCount".to_string(),
            json!(decision.baseline.conversation_count),
        );
    }
    evidence.insert(
        "recentTotalCostUsd".to_string(),
        number(round_to(row.recent.total_cost_usd, 6)),
    );
    evidence.insert(
        "baselineTotalCostUsd".to_string(),
        number(round_to(decision.baseline.total_cost_usd, 6)),
    );
    for (key, value) in [
        (
            "recentAvgCostPerCallUsd",
            decision.recent_avg_cost_per_call_usd,
        ),
        (
            "baselineAvgCostPerCallUsd",
            decision.baseline_avg_cost_per_call_usd,
        ),
        ("costPerCallMultiplier", decision.cost_per_call_multiplier),
        (
            "recentAvgTokensPerCall",
            decision.recent_avg_tokens_per_call,
        ),
        (
            "baselineAvgTokensPerCall",
            decision.baseline_avg_tokens_per_call,
        ),
        (
            "tokensPerCallMultiplier",
            decision.tokens_per_call_multiplier,
        ),
        (
            "recentAvgInputTokensPerCall",
            decision.recent_avg_input_tokens_per_call,
        ),
        (
            "recentAvgOutputTokensPerCall",
            decision.recent_avg_output_tokens_per_call,
        ),
        (
            "baselineAvgInputTokensPerCall",
            decision.baseline_avg_input_tokens_per_call,
        ),
        (
            "baselineAvgOutputTokensPerCall",
            decision.baseline_avg_output_tokens_per_call,
        ),
    ] {
        evidence.insert(key.to_string(), number(value));
    }
    if let Some(recent_avg) = decision.recent_avg_cost_per_conversation_usd {
        evidence.insert(
            "recentAvgCostPerConversationUsd".to_string(),
            number(recent_avg),
        );
        if let Some(baseline_avg) = decision.baseline_avg_cost_per_conversation_usd {
            evidence.insert(
                "baselineAvgCostPerConversationUsd".to_string(),
                number(baseline_avg),
            );
        }
        if let Some(multiplier) = decision.cost_per_conversation_multiplier {
            evidence.insert(
                "costPerConversationMultiplier".to_string(),
                number(multiplier),
            );
        }
    }
    if let Some(recent_avg) = decision.recent_avg_tokens_per_conversation {
        evidence.insert(
            "recentAvgTokensPerConversation".to_string(),
            number(recent_avg),
        );
        if let Some(baseline_avg) = decision.baseline_avg_tokens_per_conversation {
            evidence.insert(
                "baselineAvgTokensPerConversation".to_string(),
                number(baseline_avg),
            );
        }
        if let Some(multiplier) = decision.tokens_per_conversation_multiplier {
            evidence.insert(
                "tokensPerConversationMultiplier".to_string(),
                number(multiplier),
            );
        }
    }
    if let Some(daily) = decision.estimated_daily_cost_increase_usd {
        evidence.insert("estimatedDailyCostIncreaseUsd".to_string(), number(daily));
    }
    if let Some(percent) = decision.cost_increase_percent {
        evidence.insert("costIncreasePercent".to_string(), number(percent));
    }
    if let Some(deploy) = finding.deploy.as_ref() {
        evidence.insert("deployChangeId".to_string(), json!(deploy.change_id));
        if let Some(version) = &deploy.version {
            evidence.insert("deployVersion".to_string(), json!(version));
        }
        if let Some(sha) = &deploy.commit_sha {
            evidence.insert("deployCommitSha".to_string(), json!(sha));
        }
        evidence.insert("deployTime".to_string(), json!(deploy.change_time));
    }
    evidence
}

/// `buildCandidate`: the insight a slice whose cost regressed becomes.
pub fn cost_regression_candidate(
    finding: &CostRegressionFinding,
    service_name: Option<&str>,
    windows: CostWindows,
) -> InsightCandidate {
    let row = &finding.row;
    let decision = &finding.decision;
    let deploy = finding.deploy.as_ref();
    let service_id = js::trim(&row.service_id).to_string();
    let safe_service_name = service_name.and_then(label_or_none);
    let safe_model = label_or_none(&row.model);
    let safe_operation = label_or_none(&row.operation_name);
    let safe_provider = label_or_none(&row.provider);
    let service_label = safe_service_name
        .clone()
        .unwrap_or_else(|| service_id.clone());
    let subject: Vec<&str> = [safe_model.as_deref(), safe_operation.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let subject_label = if subject.is_empty() {
        "LLM calls".to_string()
    } else {
        subject.join(" ")
    };
    let baseline_kind = if deploy.is_some() {
        "post_deploy"
    } else if decision.used_7d {
        "prior_7d"
    } else {
        "prior_24h"
    };
    let baseline_start = if decision.used_7d {
        windows.baseline_7d_start
    } else {
        windows.baseline_24h_start
    };
    let baseline_window_label = if decision.used_7d {
        format!("prior {LLM_COST_BASELINE_7D_WINDOW_DAYS}d")
    } else {
        format!("prior {LLM_COST_BASELINE_24H_WINDOW_HOURS}h")
    };
    let driver_label = decision
        .regression_driver
        .map_or("tokens per call", CostDriver::label);
    let deploy_suffix = match deploy {
        Some(CostDeployContext {
            version: Some(version),
            ..
        }) => format!(" after deploy {version}"),
        Some(_) => " after a deploy".to_string(),
        None => String::new(),
    };

    let labels = CostRegressionLabels {
        service_id: &service_id,
        safe_service_name: safe_service_name.as_deref(),
        service_label: &service_label,
        safe_model: safe_model.as_deref(),
        safe_operation: safe_operation.as_deref(),
        safe_provider: safe_provider.as_deref(),
        driver_label,
        baseline_window_label: &baseline_window_label,
        baseline_kind,
        baseline_start,
    };
    let detail_markdown = cost_regression_detail_markdown(finding, &labels);
    let evidence = cost_regression_evidence_map(finding, &labels, windows);

    InsightCandidate {
        insight_type: LLM_COST_REGRESSION,
        fingerprint: cost_regression_fingerprint(
            &service_id,
            safe_model.as_deref(),
            safe_operation.as_deref(),
        ),
        title: format!(
            "AI {driver_label} jumped {}x on {subject_label} in {service_label}{deploy_suffix}",
            to_fixed(decision.driver_multiplier, 1)
        ),
        detail_markdown,
        severity: decision.severity,
        evidence: json!({ "llmCostRegression": Value::Object(evidence) }),
        service_name: safe_service_name,
        resource_id: None,
        telemetry_service_id: is_valid_uuid(&service_id)
            .then(|| Uuid::parse_str(&service_id).ok())
            .flatten(),
        telemetry_exception_id: None,
        trace_id: None,
        metric_name: None,
    }
}

/// `readRecentDeploys`: the latest deploy of the last two hours of each of `service_ids`; none
/// when the changes cannot be read.
async fn read_recent_deploys(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    now: DateTime<Utc>,
) -> HashMap<String, CostDeployContext> {
    let valid: HashSet<String> = service_ids
        .iter()
        .filter(|id| is_valid_uuid(id))
        .map(|id| js::trim(id).to_lowercase())
        .filter(|id| !id.is_empty())
        .collect();
    if valid.is_empty() {
        return HashMap::new();
    }
    let mut statement = Statement::new();
    statement
        .push_sql(
            "SELECT _id, time, eventType, title, primaryEntityId, attributes FROM ChangeEventV1 WHERE projectId = ",
        )
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(
            ChParamType::DateTime64,
            clickhouse_time(now - ChronoDuration::hours(LLM_COST_DEPLOY_LOOKBACK_HOURS)),
        )
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(now))
        .push_sql(" ORDER BY time DESC LIMIT ")
        .push_param(ChParamType::UInt64, LLM_COST_MAX_CHANGES_READ.to_string());
    let rows = match clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(%project_id, %error, "LlmCostRegressionDetector: could not read recent deploys");
            return HashMap::new();
        }
    };
    let text = |row: &Value, key: &str| match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    };
    let changes: Vec<CostChange> = rows
        .iter()
        .filter_map(|row| {
            // A change with no time is not one (`toRecordedChange`).
            let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
            let service_id = Some(text(row, "primaryEntityId")).filter(|id| !id.is_empty());
            let attributes = row
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            Some(CostChange {
                id: text(row, "_id"),
                time,
                service_id,
                fields: ChangeFields::read(&attributes),
            })
        })
        .filter(|change| {
            change
                .service_id
                .as_deref()
                .is_some_and(|id| valid.contains(&js::trim(id).to_lowercase()))
        })
        .collect();
    select_latest_deploys_by_service(&changes)
}

/// Node's `LlmCostRegressionDetector`. Reads the project's AI calls and changes in
/// ClickHouse.
#[derive(Debug, Clone, Copy, Default)]
pub struct LlmCostRegressionDetector;

#[async_trait]
impl InsightDetector for LlmCostRegressionDetector {
    fn insight_type(&self) -> &'static str {
        LLM_COST_REGRESSION
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        // Fail closed: the company AI tools' private services are known before a span is read.
        let restricted = restricted_service_ids(ctx.pool, ctx.project_id).await?;
        let excluded = excluded_service_ids(&restricted);
        let recent_start = ctx.now - ChronoDuration::hours(LLM_COST_RECENT_WINDOW_HOURS);
        let baseline_24h_start =
            recent_start - ChronoDuration::hours(LLM_COST_BASELINE_24H_WINDOW_HOURS);
        let baseline_7d_start =
            recent_start - ChronoDuration::days(LLM_COST_BASELINE_7D_WINDOW_DAYS);

        // Stage one: the window and the day before, in one pass.
        let statement = recent_and_24h_statement(
            ctx.project_id,
            recent_start,
            baseline_24h_start,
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
        let mut slices: Vec<CostSliceRow> = rows
            .iter()
            .map(read_cost_slice_row)
            .filter(|row| {
                let key = js::trim(&row.service_id).to_lowercase();
                !key.is_empty() && !restricted.contains(&key)
            })
            .collect();
        if slices.is_empty() {
            return Ok(Vec::new());
        }

        // Stage 1b: the week before, only of the services whose day had too few calls.
        let mut fallback: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for row in &slices {
            if !needs_seven_day_baseline(row) {
                continue;
            }
            let normalized = js::trim(&row.service_id).to_lowercase();
            if !seen.contains(&normalized)
                && is_valid_uuid(&row.service_id)
                && fallback.len() < LLM_COST_MAX_7D_FALLBACK_SERVICES
            {
                seen.insert(normalized);
                fallback.push(row.service_id.clone());
            }
        }
        if !fallback.is_empty() {
            let statement = seven_day_baseline_statement(
                ctx.project_id,
                baseline_7d_start,
                recent_start,
                &fallback,
                &excluded,
            );
            match clickhouse
                .query_statement_json_values(&statement, &query_settings())
                .await
            {
                Ok(rows) => {
                    let weeks: Vec<CostBaselineRow> =
                        rows.iter().map(read_cost_baseline_row).collect();
                    slices = attach_seven_day_baselines(&slices, &weeks);
                }
                Err(error) => tracing::debug!(
                    project_id = %ctx.project_id,
                    %error,
                    "LlmCostRegressionDetector: could not read 7d fallback baseline"
                ),
            }
        }

        let findings = evaluate_cost_rows(
            &slices,
            &restricted,
            ctx.sensitivity_multiplier,
            &HashMap::new(),
        );
        if findings.is_empty() {
            return Ok(Vec::new());
        }
        let service_ids: Vec<String> = findings
            .iter()
            .map(|finding| finding.row.service_id.clone())
            .collect();
        let (names, deploys) = tokio::join!(
            read_service_names(
                ctx.pool,
                ctx.project_id,
                &service_ids,
                "LlmCostRegressionDetector"
            ),
            read_recent_deploys(clickhouse, ctx.project_id, &service_ids, ctx.now),
        );
        let windows = CostWindows {
            window_start: recent_start,
            window_end: ctx.now,
            baseline_24h_start,
            baseline_7d_start,
        };
        Ok(findings
            .into_iter()
            .map(|mut finding| {
                let key = js::trim(&finding.row.service_id).to_lowercase();
                if let Some(deploy) = deploys.get(&key) {
                    finding.deploy = Some(deploy.clone());
                }
                cost_regression_candidate(&finding, names.get(&key).map(String::as_str), windows)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const RESTRICTED: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

    fn metrics(calls: u64, conversations: u64, cost: f64, tokens: u64) -> CostWindowMetrics {
        CostWindowMetrics {
            call_count: calls,
            conversation_count: conversations,
            total_cost_usd: cost,
            total_tokens: tokens,
            input_tokens: tokens * 3 / 4,
            output_tokens: tokens / 4,
        }
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn windows() -> CostWindows {
        CostWindows {
            window_start: at("2026-12-07T14:00:00Z"),
            window_end: at("2026-12-07T15:00:00Z"),
            baseline_24h_start: at("2026-12-06T14:00:00Z"),
            baseline_7d_start: at("2026-11-30T14:00:00Z"),
        }
    }

    #[test]
    fn a_call_costing_twice_its_baseline_is_a_regression() {
        // $0.01 a call the day before, $0.03 now: 3x, High.
        let decision = evaluate_cost_regression(
            &metrics(100, 0, 3.0, 50_000),
            &metrics(1000, 0, 10.0, 500_000),
            None,
            1.0,
        );
        assert!(decision.is_regression);
        assert_eq!(decision.regression_driver, Some(CostDriver::CostPerCall));
        assert_eq!(decision.driver_multiplier, 3.0);
        assert_eq!(decision.recent_avg_cost_per_call_usd, 0.03);
        assert_eq!(decision.baseline_avg_cost_per_call_usd, 0.01);
        assert_eq!(decision.severity, "High");
        assert!(!decision.used_7d);
        // $2 more in the hour: $48 a day.
        assert_eq!(decision.estimated_daily_cost_increase_usd, Some(48.0));
        assert_eq!(decision.cost_increase_percent, Some(200.0));
        assert_eq!(decision.recent_avg_cost_per_conversation_usd, None);
        // 1.4x is none; 1.5x is, Medium.
        assert!(
            !evaluate_cost_regression(
                &metrics(100, 0, 1.4, 50_000),
                &metrics(1000, 0, 10.0, 500_000),
                None,
                1.0
            )
            .is_regression
        );
        let medium = evaluate_cost_regression(
            &metrics(100, 0, 1.5, 50_000),
            &metrics(1000, 0, 10.0, 500_000),
            None,
            1.0,
        );
        assert!(medium.is_regression);
        assert_eq!(medium.severity, "Medium");
        // A tuned-down detector asks more.
        assert!(
            !evaluate_cost_regression(
                &metrics(100, 0, 1.5, 50_000),
                &metrics(1000, 0, 10.0, 500_000),
                None,
                1.5
            )
            .is_regression
        );
    }

    #[test]
    fn tiny_rises_are_no_regression() {
        // 3x of a hundredth of a cent: under the hour's spend and the rise floors.
        assert!(
            !evaluate_cost_regression(
                &metrics(100, 0, 0.03, 100),
                &metrics(1000, 0, 0.1, 1000),
                None,
                1.0
            )
            .is_regression
        );
        // Too few calls on either side.
        assert!(
            !evaluate_cost_regression(
                &metrics(19, 0, 3.0, 50_000),
                &metrics(1000, 0, 10.0, 500_000),
                None,
                1.0
            )
            .is_regression
        );
        assert!(
            !evaluate_cost_regression(
                &metrics(100, 0, 3.0, 50_000),
                &metrics(19, 0, 0.19, 9_500),
                None,
                1.0
            )
            .is_regression
        );
    }

    #[test]
    fn tokens_are_the_driver_when_the_dollars_did_not_rise() {
        // No cost reported: 600 tokens a call against 200.
        let decision = evaluate_cost_regression(
            &metrics(100, 0, 0.0, 60_000),
            &metrics(1000, 0, 0.0, 200_000),
            None,
            1.0,
        );
        assert!(decision.is_regression);
        assert_eq!(decision.regression_driver, Some(CostDriver::TokensPerCall));
        assert_eq!(decision.driver_multiplier, 3.0);
        assert_eq!(decision.estimated_daily_cost_increase_usd, None);
        // Under 500 tokens a call is none.
        assert!(
            !evaluate_cost_regression(
                &metrics(100, 0, 0.0, 45_000),
                &metrics(1000, 0, 0.0, 100_000),
                None,
                1.0
            )
            .is_regression
        );
    }

    #[test]
    fn a_conversation_costing_more_wins_when_its_multiple_is_bigger() {
        // Per call 2x; per conversation 4x (half the conversations for the same calls).
        let decision = evaluate_cost_regression(
            &metrics(100, 10, 2.0, 50_000),
            &metrics(1000, 200, 10.0, 500_000),
            None,
            1.0,
        );
        assert_eq!(
            decision.regression_driver,
            Some(CostDriver::CostPerConversation)
        );
        assert_eq!(decision.driver_multiplier, 4.0);
        assert_eq!(decision.recent_avg_cost_per_conversation_usd, Some(0.2));
        assert_eq!(decision.baseline_avg_cost_per_conversation_usd, Some(0.05));
        // $2 against $0.05 x 10 conversations: $1.50 more in the hour, $36 a day.
        assert_eq!(decision.estimated_daily_cost_increase_usd, Some(36.0));
    }

    #[test]
    fn the_week_stands_in_for_a_day_with_too_few_calls() {
        let recent = metrics(100, 0, 3.0, 50_000);
        let day = metrics(5, 0, 0.05, 2_500);
        let week = metrics(700, 0, 7.0, 350_000);
        let row = CostSliceRow {
            service_id: SERVICE_A.to_string(),
            model: "gpt-4o".to_string(),
            operation_name: "chat".to_string(),
            recent,
            baseline_24h: day,
            ..CostSliceRow::default()
        };
        assert!(needs_seven_day_baseline(&row));
        assert!(!evaluate_cost_regression(&recent, &day, None, 1.0).is_regression);
        let decision = evaluate_cost_regression(&recent, &day, Some(&week), 1.0);
        assert!(decision.is_regression);
        assert!(decision.used_7d);
        assert_eq!(decision.baseline.call_count, 700);
        let attached = attach_seven_day_baselines(
            &[row],
            &[CostBaselineRow {
                service_id: SERVICE_A.to_uppercase(),
                model: "GPT-4o".to_string(),
                operation_name: "chat".to_string(),
                baseline: week,
            }],
        );
        assert_eq!(attached[0].baseline_7d, Some(week));
        let finding =
            evaluate_cost_rows(&attached, &HashSet::new(), 1.0, &HashMap::new()).remove(0);
        let candidate = cost_regression_candidate(&finding, Some("chat-api"), windows());
        let evidence = &candidate.evidence["llmCostRegression"];
        assert_eq!(evidence["baselineKind"], "prior_7d");
        assert_eq!(evidence["baselineStartTime"], "2026-11-30T14:00:00.000Z");
        assert!(candidate
            .detail_markdown
            .contains("- Regression driver: cost per call (3.0x vs prior 7d baseline)"));
    }

    #[test]
    fn the_latest_deploy_of_a_service_is_named_never_oneuptimes_own() {
        let change =
            |id: &str, minutes: i64, source: Option<&str>, version: Option<&str>| CostChange {
                id: id.to_string(),
                time: at("2026-12-07T15:00:00Z") - ChronoDuration::minutes(minutes),
                service_id: Some(SERVICE_A.to_uppercase()),
                fields: ChangeFields {
                    source: source.map(str::to_string),
                    version: version.map(str::to_string),
                    commit_sha: Some("1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b".to_string()),
                    ..ChangeFields::default()
                },
            };
        let deploys = select_latest_deploys_by_service(&[
            change("fix", 5, Some("oneuptime-ai"), Some("v9")),
            change("latest", 20, Some("github"), Some("v2.4.1")),
            change("older", 70, Some("github"), Some("v2.4.0")),
        ]);
        let deploy = deploys.get(SERVICE_A).cloned().unwrap_or_default();
        assert_eq!(deploy.change_id, "latest");
        assert_eq!(deploy.version.as_deref(), Some("v2.4.1"));
        assert_eq!(deploy.commit_sha.as_deref(), Some("1a2b3c4"));
        assert_eq!(deploy.change_time, "2026-12-07T14:40:00.000Z");
    }

    #[test]
    fn the_insight_names_the_slice_its_averages_and_the_deploy() {
        let row = CostSliceRow {
            service_id: SERVICE_A.to_string(),
            model: "gpt-4o".to_string(),
            operation_name: "chat".to_string(),
            provider: "openai".to_string(),
            recent: metrics(100, 0, 3.0, 50_000),
            baseline_24h: metrics(1000, 0, 10.0, 500_000),
            baseline_7d: None,
        };
        let deploys: HashMap<String, CostDeployContext> = [(
            SERVICE_A.to_string(),
            CostDeployContext {
                change_id: "change-1".to_string(),
                change_time: "2026-12-07T14:40:00.000Z".to_string(),
                version: Some("v2.4.1".to_string()),
                commit_sha: Some("1a2b3c4".to_string()),
            },
        )]
        .into_iter()
        .collect();
        let finding = evaluate_cost_rows(&[row], &HashSet::new(), 1.0, &deploys).remove(0);
        let candidate = cost_regression_candidate(&finding, Some("chat-api"), windows());
        assert_eq!(candidate.insight_type, "LlmCostRegression");
        assert_eq!(
            candidate.fingerprint,
            format!("llm-cost-regression:{SERVICE_A}:gpt-4o:chat")
        );
        assert_eq!(
            candidate.title,
            "AI cost per call jumped 3.0x on gpt-4o chat in chat-api after deploy v2.4.1"
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.trace_id, None);
        assert_eq!(
            candidate.detail_markdown,
            "**AI cost / token regression detected**\n\n- Service: chat-api\n- Model: `gpt-4o`\n- Operation: `chat`\n- Provider: `openai`\n- Regression driver: cost per call (3.0x vs prior 24h baseline)\n- Avg cost per call: $0.0300 vs $0.0100 (3.0x) across 100 recent calls (1000 baseline)\n- Avg tokens per call: 500 (375 in / 125 out) vs 500 baseline (1.0x)\n- Recent total spend (last 1h): $3.00 (est. +$48.00/day above baseline)\n- Recent deploy: `v2.4.1` (commit `1a2b3c4`) at 2026-12-07T14:40:00.000Z"
        );
        let evidence = &candidate.evidence["llmCostRegression"];
        assert_eq!(evidence["regressionDriver"], "cost_per_call");
        assert_eq!(evidence["baselineKind"], "post_deploy");
        assert_eq!(evidence["baselineStartTime"], "2026-12-06T14:00:00.000Z");
        assert_eq!(evidence["baselineEndTime"], "2026-12-07T14:00:00.000Z");
        assert_eq!(evidence["recentTotalCostUsd"], 3);
        assert_eq!(evidence["costPerCallMultiplier"], 3);
        assert_eq!(evidence["estimatedDailyCostIncreaseUsd"], 48);
        assert_eq!(evidence["costIncreasePercent"], 200);
        assert_eq!(evidence["deployChangeId"], "change-1");
        assert_eq!(evidence["deployVersion"], "v2.4.1");
        assert_eq!(evidence["deployCommitSha"], "1a2b3c4");
        assert!(evidence.get("recentConversationCount").is_none());
        assert!(evidence.get("recentAvgCostPerConversationUsd").is_none());
        // A service no longer known is named by its id; no deploy, no suffix.
        let plain = evaluate_cost_rows(
            std::slice::from_ref(&finding.row),
            &HashSet::new(),
            1.0,
            &HashMap::new(),
        )
        .remove(0);
        let unnamed = cost_regression_candidate(&plain, None, windows());
        assert_eq!(
            unnamed.title,
            format!("AI cost per call jumped 3.0x on gpt-4o chat in {SERVICE_A}")
        );
        assert_eq!(
            unnamed.evidence["llmCostRegression"]["baselineKind"],
            "prior_24h"
        );
    }

    #[test]
    fn restricted_services_are_left_out_the_most_expensive_first() {
        let row = |service: &str, model: &str, cost: f64| CostSliceRow {
            service_id: service.to_string(),
            model: model.to_string(),
            operation_name: "chat".to_string(),
            recent: metrics(100, 0, cost, 50_000),
            baseline_24h: metrics(1000, 0, 10.0, 500_000),
            ..CostSliceRow::default()
        };
        let mut rows = vec![row(&RESTRICTED.to_uppercase(), "gpt-4o", 30.0)];
        for index in 0..8 {
            rows.push(row(
                SERVICE_A,
                &format!("model-{index}"),
                2.0 + f64::from(index),
            ));
        }
        let restricted: HashSet<String> = [RESTRICTED.to_string()].into_iter().collect();
        let findings = evaluate_cost_rows(&rows, &restricted, 1.0, &HashMap::new());
        assert_eq!(findings.len(), LLM_COST_MAX_INSIGHTS);
        assert!(findings
            .iter()
            .all(|finding| finding.row.service_id == SERVICE_A));
        assert_eq!(findings[0].row.model, "model-7");
    }

    #[test]
    fn dollars_are_written_as_people_read_them() {
        assert_eq!(format_usd(0.0), "$0.00");
        assert_eq!(format_usd(f64::NAN), "$0.00");
        assert_eq!(format_usd(12.345), "$12.35");
        assert_eq!(format_usd(0.0123), "$0.0123");
        assert_eq!(format_usd(0.001234), "$0.00123");
    }

    #[test]
    fn each_call_is_counted_once_and_the_reads_name_no_person() {
        let now = at("2026-12-07T15:00:00Z");
        let statement = recent_and_24h_statement(
            Uuid::nil(),
            now - ChronoDuration::hours(1),
            now - ChronoDuration::hours(25),
            now,
            &[RESTRICTED.to_string()],
        );
        let sql = &statement.sql;
        for part in [
            "AS tokensCovered",
            "AS costCovered",
            "INNER JOIN",
            "isLlmSpan = 1",
            "primaryEntityId NOT IN ",
            "HAVING recentCallCount >= 20 OR recentConversationCount >= 10",
            "baselineOutputTokens FROM (SELECT",
        ] {
            assert!(sql.contains(part), "{part} is not in {sql}");
        }
        for private in ["llmUserMessagePreview", "llmUserEmail", "llmUserId"] {
            assert!(!sql.contains(private), "{private} is in {sql}");
        }
        let week = seven_day_baseline_statement(
            Uuid::nil(),
            now - ChronoDuration::days(8),
            now - ChronoDuration::hours(1),
            &[SERVICE_A.to_string()],
            &[],
        );
        assert!(week.sql.contains("primaryEntityId IN "));
        assert!(!week.sql.contains("NOT IN"));
    }
}

#[cfg(test)]
#[path = "llm_costs_tests.rs"]
mod coverage_tests;
