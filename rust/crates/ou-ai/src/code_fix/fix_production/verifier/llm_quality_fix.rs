//! A merged AI app quality / tool-loop / cost fix pull request (`FixLlmQuality`, #13210, or a
//! `CodeRequest` opened from an `LlmBadAnswerSpike` / `LlmToolLoop` / `LlmCostRegression`
//! insight), watched in production (Node's `LlmQualityFixWatch.ts`).
//!
//! Captures the pre-merge OpenTelemetry `gen_ai.*` baseline once on the first check after merge,
//! waits for the deploy shipping the fix, compares post-deploy readings alongside the LLM p99
//! latency non-regression guardrail, runs `FixProductionSideEffectGuard` for service-wide
//! regressions, and resolves/reopens the originating `AIInsight`(s).
//!
//! Strictly privacy-safe:
//! - Fails closed if `LlmConversationPrivacy` restricts the service.
//! - Never reads prompts, completions, `llmUserMessagePreview`, raw tool arguments, or user
//!   identity from ClickHouse.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::statement::{ChParamType, ParamOptions, Statement};
use ou_db_ch::{QuerySettings, TimeoutOverflowMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    database_error, since_deploy_window_start, to_iso, uuid_of, FixProductionVerifier, FollowedFix,
    VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::llm_quality_verdict::{
    decide_llm_quality_baseline, decide_llm_quality_verdict, describe_llm_quality_target,
    LlmQualityFixKind, LlmQualityMeasure, LlmQualityTargetLabel, LlmQualityVerdictInput,
    LLM_QUALITY_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::SideEffectGuardInput;
use crate::code_fix::fix_production::telemetry::{
    clickhouse_time, FIX_TELEMETRY_READ_SECONDS, SERVICE_VERSION_ATTRIBUTE,
};
use crate::code_fix::fix_production::verdict::{
    decide_deploy_wait, is_measure_due, watched_milliseconds, FixProductionVerdict, HOUR_IN_MS,
};
use crate::insight_scan::llm_calls::{
    first_attribute_sql, round_to, to_non_negative_float, to_non_negative_int,
    CONVERSATION_KEY_SQL, IS_ANSWER_SQL, MODEL_SQL,
};
use crate::insight_scan::llm_costs::{push_covered_condition, CountedCallsScope};
use crate::insight_scan::llm_tool_loops::{
    analyze_conversation_tool_sequence, ToolCallObservation,
    LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION, LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS,
    LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
};
use crate::insight_scan::{
    restricted_service_ids, LLM_BAD_ANSWER_SPIKE, LLM_COST_REGRESSION, LLM_TOOL_LOOP,
};
use crate::AiError;

const TABLE_NAME: &str = "SpanItemV3";
const IS_BAD_ANSWER_SQL: &str = "(statusCode = 2 OR notEmpty(llmIssues))";
const TOOL_NAME_EXPR_SQL: &str = "if(ifNull(llmToolName, '') != '', llmToolName, ifNull(name, ''))";
const TOOL_CALL_ARGUMENTS_ATTRIBUTE_KEYS: [&str; 3] = [
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];
const MAX_MARKED_INSIGHTS: usize = 16;

/// Pre-merge OpenTelemetry `gen_ai.*` quality, tool-loop, cost/token, and p99-latency baseline
/// (`LlmQualityFixBaseline`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmQualityFixBaseline {
    pub kind: LlmQualityFixKind,
    pub service_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looped_tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looped_signature_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_loop_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regression_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insight_ids: Option<Vec<String>>,
    pub call_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bad_answer_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bad_answer_rate_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looped_conversation_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_loop_rate_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_turns_per_conversation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost_per_call_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_tokens_per_call: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost_per_conversation_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_tokens_per_conversation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p99_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_span_count: Option<u64>,
    pub from: String,
    pub to: String,
}

impl LlmQualityFixBaseline {
    fn as_measure(&self) -> LlmQualityMeasure {
        LlmQualityMeasure {
            call_count: self.call_count,
            conversation_count: self.conversation_count,
            bad_answer_count: self.bad_answer_count,
            bad_answer_rate_percent: self.bad_answer_rate_percent,
            looped_conversation_count: self.looped_conversation_count,
            tool_loop_rate_percent: self.tool_loop_rate_percent,
            avg_turns_per_conversation: self.avg_turns_per_conversation,
            avg_cost_per_call_usd: self.avg_cost_per_call_usd,
            avg_tokens_per_call: self.avg_tokens_per_call,
            avg_cost_per_conversation_usd: self.avg_cost_per_conversation_usd,
            avg_tokens_per_conversation: self.avg_tokens_per_conversation,
            p99_latency_ms: self.p99_latency_ms,
            latency_span_count: self.latency_span_count,
        }
    }

    fn target_label(&self) -> String {
        describe_llm_quality_target(LlmQualityTargetLabel {
            service_name: self.service_name.as_deref(),
            model: self.model.as_deref(),
            operation_name: self.operation_name.as_deref(),
            agent_name: self.agent_name.as_deref(),
            looped_tool_name: self.looped_tool_name.as_deref(),
        })
    }

    fn to_target(&self, service_id: Uuid) -> LlmQualityWatchTarget {
        LlmQualityWatchTarget {
            kind: self.kind,
            service_id,
            service_name: self.service_name.clone(),
            model: self.model.clone(),
            operation_name: self.operation_name.clone(),
            agent_name: self.agent_name.clone(),
            provider: self.provider.clone(),
            looped_tool_name: self.looped_tool_name.clone(),
            looped_signature_hash: self.looped_signature_hash.clone(),
            tool_loop_mode: self.tool_loop_mode.clone(),
            regression_driver: self.regression_driver.clone(),
            insight_id: uuid_of(self.insight_id.as_deref()),
            insight_ids: self.insight_ids.clone(),
        }
    }
}

/// Resolved target of an `LlmQuality` watch (`LlmQualityWatchTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmQualityWatchTarget {
    pub kind: LlmQualityFixKind,
    pub service_id: Uuid,
    pub service_name: Option<String>,
    pub model: Option<String>,
    pub operation_name: Option<String>,
    pub agent_name: Option<String>,
    pub provider: Option<String>,
    pub looped_tool_name: Option<String>,
    pub looped_signature_hash: Option<String>,
    pub tool_loop_mode: Option<String>,
    pub regression_driver: Option<String>,
    pub insight_id: Option<Uuid>,
    pub insight_ids: Option<Vec<String>>,
}

fn read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(FIX_TELEMETRY_READ_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    }
}

fn append_version_filter(statement: &mut Statement, version: Option<&str>) {
    if let Some(version) = version.filter(|v| !v.is_empty()) {
        statement.push_sql(" AND attributes[");
        statement.push_text_param(SERVICE_VERSION_ATTRIBUTE, ParamOptions::plain());
        statement.push_sql("] = ");
        statement.push_text_param(version, ParamOptions::plain());
    }
}

fn failure_mode_to_fix_kind(mode: &str) -> Option<LlmQualityFixKind> {
    match mode {
        "BadAnswerSpike" => Some(LlmQualityFixKind::BadAnswerRate),
        "ToolLoop" => Some(LlmQualityFixKind::ToolLoop),
        "CostRegression" => Some(LlmQualityFixKind::CostRegression),
        _ => None,
    }
}

fn read_trimmed(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let taken: Vec<u16> = raw.encode_utf16().take(max_len).collect();
    let trimmed = String::from_utf16_lossy(&taken).trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn read_tool_loop_mode(value: Option<&Value>) -> Option<String> {
    match value?.as_str()?.trim() {
        mode @ ("repeated_tool_call" | "turns_spike" | "both") => Some(mode.to_string()),
        _ => None,
    }
}

fn read_regression_driver(value: Option<&Value>) -> Option<String> {
    match value?.as_str()?.trim() {
        driver @ ("cost_per_call"
        | "tokens_per_call"
        | "cost_per_conversation"
        | "tokens_per_conversation") => Some(driver.to_string()),
        _ => None,
    }
}

fn is_safe_signature_hash(value: &str) -> bool {
    let Some(hex_part) = value.strip_prefix("sig:") else {
        return false;
    };
    (8..=64).contains(&hex_part.len())
        && hex_part
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn read_safe_signature_hash(value: Option<&Value>) -> Option<String> {
    let raw = read_trimmed(value, 80)?.to_lowercase();
    is_safe_signature_hash(&raw).then_some(raw)
}

/// ClickHouse statement for `BadAnswerRate` + LLM p99 latency (`buildBadAnswerWindowStatement`).
pub fn build_bad_answer_window_statement(
    project_id: Uuid,
    service_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    model: Option<&str>,
    operation_name: Option<&str>,
    version: Option<&str>,
) -> Statement {
    let mut statement = Statement::from_sql(&format!(
        "SELECT count() AS callCount, \
         countIf({IS_BAD_ANSWER_SQL}) AS badAnswerCount, \
         quantileTDigest(0.99)(toFloat64(durationUnixNano)) / 1000000 AS p99LatencyMs, \
         countIf(durationUnixNano > 0) AS latencySpanCount \
         FROM {TABLE_NAME} WHERE projectId = "
    ));
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, service_id.to_string())
        .push_sql(" AND isLlmSpan = 1 AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND startTime < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(&format!(" AND retentionDate >= now() AND {IS_ANSWER_SQL}"));
    if let Some(model) = model.filter(|s| !s.is_empty()) {
        statement.push_sql(&format!(" AND {MODEL_SQL} = "));
        statement.push_text_param(model, ParamOptions::plain());
    }
    if let Some(operation) = operation_name.filter(|s| !s.is_empty()) {
        statement.push_sql(" AND ifNull(llmOperation, '') = ");
        statement.push_text_param(operation, ParamOptions::plain());
    }
    append_version_filter(&mut statement, version);
    statement
}

/// ClickHouse statement for `ToolLoop` conversation count, avg turns, and LLM p99 latency
/// (`buildToolLoopTurnsStatement`).
pub fn build_tool_loop_turns_statement(
    project_id: Uuid,
    service_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    agent_name: Option<&str>,
    model: Option<&str>,
    version: Option<&str>,
) -> Statement {
    let mut statement = Statement::from_sql(&format!(
        "SELECT count() AS conversationCount, \
         sum(turnCount) AS callCount, \
         avg(turnCount) AS avgTurnsPerConversation, \
         quantileTDigest(0.99)(convP99Ms) AS p99LatencyMs, \
         sum(latencySpans) AS latencySpanCount \
         FROM (SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         count() AS turnCount, \
         quantileTDigest(0.99)(toFloat64(durationUnixNano)) / 1000000 AS convP99Ms, \
         countIf(durationUnixNano > 0) AS latencySpans \
         FROM {TABLE_NAME} WHERE projectId = "
    ));
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, service_id.to_string())
        .push_sql(" AND isLlmSpan = 1 AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND startTime < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(&format!(" AND retentionDate >= now() AND {IS_ANSWER_SQL}"));
    if let Some(agent) = agent_name.filter(|s| !s.is_empty()) {
        statement.push_sql(" AND ifNull(llmAgentName, '') = ");
        statement.push_text_param(agent, ParamOptions::plain());
    }
    if let Some(model) = model.filter(|s| !s.is_empty()) {
        statement.push_sql(&format!(" AND {MODEL_SQL} = "));
        statement.push_text_param(model, ParamOptions::plain());
    }
    append_version_filter(&mut statement, version);
    statement.push_sql(" GROUP BY conversationKey)");
    statement
}

/// ClickHouse statement for `ToolLoop` repeated tool calls (`buildToolLoopConversationsStatement`).
/// Tool arguments are hashed inside ClickHouse via `cityHash64` so raw arguments never leave
/// ClickHouse.
pub fn build_tool_loop_conversations_statement(
    project_id: Uuid,
    service_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    agent_name: Option<&str>,
    version: Option<&str>,
) -> Statement {
    let raw_args_sql = first_attribute_sql(&TOOL_CALL_ARGUMENTS_ATTRIBUTE_KEYS);
    let max_calls = LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION;
    let mut statement = Statement::from_sql(&format!(
        "SELECT conversationKey, \
         groupArray({max_calls})(toolName) AS toolNames, \
         groupArray({max_calls})(signatureHash) AS signatureHashes, \
         groupArray({max_calls})(hasArgs) AS hasArgsList, \
         groupArray({max_calls})(startTimeUnixNano) AS startNanos \
         FROM (SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         startTimeUnixNano, \
         {TOOL_NAME_EXPR_SQL} AS toolName, \
         if({raw_args_sql} != '', 1, 0) AS hasArgs, \
         lower(hex(cityHash64({TOOL_NAME_EXPR_SQL}, {raw_args_sql}))) AS signatureHash \
         FROM {TABLE_NAME} WHERE projectId = "
    ));
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, service_id.to_string())
        .push_sql(" AND isLlmSpan = 1 AND (llmCallKind = 'tool' OR ifNull(llmToolName, '') != '') AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND startTime < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(" AND retentionDate >= now()");
    if let Some(agent) = agent_name.filter(|s| !s.is_empty()) {
        statement.push_sql(" AND ifNull(llmAgentName, '') = ");
        statement.push_text_param(agent, ParamOptions::plain());
    }
    append_version_filter(&mut statement, version);
    statement.push_sql(&format!(
        ") WHERE toolName != '' GROUP BY conversationKey \
         HAVING count() >= {LLM_TOOL_LOOP_MIN_REPEATED_CALLS} \
         ORDER BY count() DESC, conversationKey ASC \
         LIMIT {LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}"
    ));
    statement
}

/// ClickHouse statement for `CostRegression` using `LlmCountedCallsSql`
/// (`buildCostRegressionWindowStatement`).
pub fn build_cost_regression_window_statement(
    project_id: Uuid,
    service_id: Uuid,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    model: Option<&str>,
    operation_name: Option<&str>,
    version: Option<&str>,
) -> Statement {
    let service_ids = [service_id.to_string()];
    let scope = CountedCallsScope {
        project_id,
        start: from,
        end: to,
        service_ids: &service_ids,
        excluded_service_ids: &[],
    };
    let mut statement = Statement::from_sql(&format!(
        "SELECT countIf(isCountedCall) AS callCount, \
         uniqIf(conversationKey, isCountedCall) AS conversationCount, \
         sum(countedCost) AS totalCostUsd, \
         sum(countedTotalTokens) AS totalTokens, \
         countIf(isAnswerSpan) AS answerCallCount, \
         countIf(isAnswerSpan AND isBadAnswer) AS badAnswerCount, \
         quantileTDigestIf(0.99)(toFloat64(durationUnixNano), isCountedCall AND durationUnixNano > 0) / 1000000 AS p99LatencyMs, \
         countIf(isCountedCall AND durationUnixNano > 0) AS latencySpanCount \
         FROM (SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         durationUnixNano, \
         if({IS_ANSWER_SQL}, 1, 0) AS isAnswerSpan, \
         if({IS_BAD_ANSWER_SQL}, 1, 0) AS isBadAnswer, \
         if(tokensCovered, 0, if(llmTotalTokens > 0, llmTotalTokens, llmInputTokens + llmOutputTokens)) AS countedTotalTokens, \
         if(costCovered, 0, llmCost) AS countedCost, \
         if(llmCallKind = 'agent' AND (tokensCovered = 1 OR costCovered = 1), 0, if(tokensCovered = 1 AND costCovered = 1, 0, 1)) AS isCountedCall \
         FROM (SELECT traceId, spanId, parentSpanId, llmConversationId, llmCallKind, llmRequestModel, llmInputTokens, llmOutputTokens, llmTotalTokens, llmCost, durationUnixNano, statusCode, llmIssues, llmOperation, \
         if(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0, "
    ));
    push_covered_condition(&mut statement, &scope, 't');
    statement.push_sql(", 0) AS tokensCovered, if(llmCost > 0, ");
    push_covered_condition(&mut statement, &scope, 'c');
    statement.push_sql(&format!(
        ", 0) AS costCovered FROM {TABLE_NAME} WHERE projectId = "
    ));
    statement
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, service_id.to_string())
        .push_sql(" AND isLlmSpan = 1 AND (llmCost > 0 OR llmTotalTokens > 0 OR llmInputTokens > 0 OR llmOutputTokens > 0) AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(from))
        .push_sql(" AND startTime < ")
        .push_param(ChParamType::DateTime64, clickhouse_time(to))
        .push_sql(" AND retentionDate >= now()");
    if let Some(model) = model.filter(|s| !s.is_empty()) {
        statement.push_sql(&format!(" AND {MODEL_SQL} = "));
        statement.push_text_param(model, ParamOptions::plain());
    }
    if let Some(operation) = operation_name.filter(|s| !s.is_empty()) {
        statement.push_sql(" AND ifNull(llmOperation, '') = ");
        statement.push_text_param(operation, ParamOptions::plain());
    }
    append_version_filter(&mut statement, version);
    statement.push_sql("))");
    statement
}

impl FixProductionVerifier {
    /// Checks a merged `LlmQuality` fix pull request (`LlmQualityFixWatch.verify`).
    pub(super) async fn verify_llm_quality_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<LlmQualityFixBaseline> = fix.baseline("llmQuality");

        if baseline.is_none() {
            let target = match self.read_llm_quality_target(fix).await? {
                Ok(target) => target,
                Err(verdict) => {
                    self.settle(fix, run, verdict, None).await?;
                    return Ok(());
                }
            };

            if self
                .is_llm_service_restricted(fix.project_id, target.service_id)
                .await?
            {
                self.settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "This service's AI conversations are restricted, so automated post-deploy LLM quality verification was skipped.",
                    ),
                    None,
                )
                .await?;
                return Ok(());
            }

            let from = merged_at - Duration::days(LLM_QUALITY_FIX_THRESHOLDS.baseline_days);
            let measured = self
                .measure_llm_quality_window(fix.project_id, &target, from, merged_at, None)
                .await;
            let is_over = decide_deploy_wait(merged_at, run.now).is_some();
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "The pre-merge OpenTelemetry gen_ai.* baseline could not be read in the 14 days after the AI quality fix merged, so improvement cannot be verified.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };

            let measured_baseline = LlmQualityFixBaseline {
                kind: target.kind,
                service_id: target.service_id.to_string(),
                service_name: target.service_name,
                model: target.model,
                operation_name: target.operation_name,
                agent_name: target.agent_name,
                provider: target.provider,
                looped_tool_name: target.looped_tool_name,
                looped_signature_hash: target.looped_signature_hash,
                tool_loop_mode: target.tool_loop_mode,
                regression_driver: target.regression_driver,
                insight_id: target.insight_id.map(|id| id.to_string()),
                insight_ids: target
                    .insight_ids
                    .filter(|ids| !ids.is_empty())
                    .map(|ids| ids.into_iter().take(MAX_MARKED_INSIGHTS).collect()),
                call_count: measure.call_count,
                conversation_count: measure.conversation_count,
                bad_answer_count: measure.bad_answer_count,
                bad_answer_rate_percent: measure.bad_answer_rate_percent,
                looped_conversation_count: measure.looped_conversation_count,
                tool_loop_rate_percent: measure.tool_loop_rate_percent,
                avg_turns_per_conversation: measure.avg_turns_per_conversation,
                avg_cost_per_call_usd: measure.avg_cost_per_call_usd,
                avg_tokens_per_call: measure.avg_tokens_per_call,
                avg_cost_per_conversation_usd: measure.avg_cost_per_conversation_usd,
                avg_tokens_per_conversation: measure.avg_tokens_per_conversation,
                p99_latency_ms: measure.p99_latency_ms,
                latency_span_count: measure.latency_span_count,
                from: to_iso(from),
                to: to_iso(merged_at),
            };
            self.save_baseline(fix, "llmQuality", json!(measured_baseline))
                .await?;

            if let Some(thin) = decide_llm_quality_baseline(
                measured_baseline.kind,
                &measure,
                &measured_baseline.target_label(),
                measured_baseline.tool_loop_mode.as_deref(),
                measured_baseline.regression_driver.as_deref(),
            ) {
                self.settle(fix, run, thin, None).await?;
                return Ok(());
            }
            baseline = Some(measured_baseline);
        }

        let Some(baseline) = baseline else {
            return Ok(());
        };
        let Some(service_id) = uuid_of(Some(&baseline.service_id)) else {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "This AI quality fix baseline has no valid service ID, so post-deploy LLM spans cannot be measured.",
                ),
                None,
            )
            .await?;
            return Ok(());
        };

        // Re-check privacy before any post-deploy read (fail-closed if connection changed).
        if self
            .is_llm_service_restricted(fix.project_id, service_id)
            .await?
        {
            self.settle(
                fix,
                run,
                FixProductionVerdict::new(
                    FixProductionStatus::Unverifiable,
                    "This service's AI conversations are restricted, so automated post-deploy LLM quality verification was skipped.",
                ),
                None,
            )
            .await?;
            return Ok(());
        }

        let Some(shipped) = self
            .await_deploy(fix, run, Some(service_id), merged_at)
            .await?
        else {
            return Ok(());
        };

        let thresholds = LLM_QUALITY_FIX_THRESHOLDS;
        let watched = watched_milliseconds(
            shipped.deployed_at,
            run.now,
            thresholds.rollout_grace_minutes,
        );
        let has_run_a_day = watched >= thresholds.min_watch_hours * HOUR_IN_MS;
        if has_run_a_day
            && !shipped.is_new
            && !is_measure_due(
                watched,
                thresholds.min_watch_hours,
                thresholds.max_watch_days,
            )
        {
            return Ok(());
        }

        let mut since_deploy = None;
        if has_run_a_day {
            let target = baseline.to_target(service_id);
            let measured: Result<LlmQualityMeasure, String> = async {
                let version = self
                    .version_to_read(fix.project_id, Some(service_id), &shipped, run.now)
                    .await?;
                self.measure_llm_quality_window(
                    fix.project_id,
                    &target,
                    since_deploy_window_start(&shipped, version.as_deref()),
                    run.now,
                    version.as_deref(),
                )
                .await
            }
            .await;
            let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
            let Some(measure) = self
                .read_or_settle(
                    fix,
                    run,
                    is_over,
                    "Post-deploy OpenTelemetry gen_ai.* metrics could not be read before the watch ended, so AI quality improvement cannot be verified.",
                    measured,
                )
                .await?
            else {
                return Ok(());
            };
            since_deploy = Some(measure);
        }

        let baseline_measure = baseline.as_measure();
        let target_label = baseline.target_label();
        let target_verdict = decide_llm_quality_verdict(LlmQualityVerdictInput {
            kind: baseline.kind,
            deployed_at: shipped.deployed_at,
            now: run.now,
            baseline: &baseline_measure,
            since_deploy: since_deploy.as_ref(),
            deploy_label: &shipped.label(),
            target_label: &target_label,
            tool_loop_mode: baseline.tool_loop_mode.as_deref(),
            regression_driver: baseline.regression_driver.as_deref(),
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target_verdict,
                project_id: fix.project_id,
                service_id: Some(service_id),
                monitor_ids: &[],
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await
            .verdict;
        let status = verdict.status;
        self.settle(fix, run, verdict, shipped.is_new.then_some(&shipped))
            .await?;

        if matches!(
            status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            self.mark_llm_quality_insights(fix, &baseline, status).await;
        }
        Ok(())
    }

    async fn is_llm_service_restricted(
        &self,
        project_id: Uuid,
        service_id: Uuid,
    ) -> Result<bool, AiError> {
        let restricted = restricted_service_ids(&self.pool, project_id)
            .await
            .map_err(AiError::Internal)?;
        let normalized = service_id.to_string().to_lowercase();
        Ok(restricted
            .iter()
            .any(|id| id.trim().to_lowercase() == normalized))
    }

    async fn mark_llm_quality_insights(
        &self,
        fix: &FollowedFix,
        baseline: &LlmQualityFixBaseline,
        status: FixProductionStatus,
    ) {
        let mut seen: HashSet<Uuid> = HashSet::new();
        let mut ids: Vec<Uuid> = Vec::new();
        for candidate in baseline
            .insight_id
            .iter()
            .chain(baseline.insight_ids.iter().flatten())
        {
            if let Some(id) = uuid_of(Some(candidate)) {
                if ids.len() < MAX_MARKED_INSIGHTS && seen.insert(id) {
                    ids.push(id);
                }
            }
        }
        for id in ids {
            self.mark_insight(fix, id, status).await;
        }
    }

    async fn resolve_service_id_by_name(
        &self,
        project_id: Uuid,
        service_name: Option<&str>,
    ) -> Result<Option<Uuid>, AiError> {
        let Some(name) = service_name.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        sqlx::query_scalar(
            r#"SELECT "_id" FROM "Service"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)
    }

    /// Resolves the LLM watch target either from `AIRun.taskContext.llmQualityFix`
    /// (`FixLlmQuality` recipe) or from the originating `AIInsight` (`CodeRequest` opened from
    /// `LlmBadAnswerSpike` / `LlmToolLoop` / `LlmCostRegression`) (`LlmQualityFixWatch.readTarget`).
    async fn read_llm_quality_target(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<LlmQualityWatchTarget, FixProductionVerdict>, AiError> {
        let Some(ai_run) = self.read_run(fix).await? else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The AI run that opened this LLM quality pull request could not be found, so post-deploy improvement cannot be verified.",
            )));
        };

        // Path 1: dedicated FixLlmQuality recipe carrying taskContext.llmQualityFix.
        if let Some(raw_ctx) = ai_run
            .task_context
            .as_ref()
            .and_then(|ctx| ctx.get("llmQualityFix"))
            .and_then(Value::as_object)
        {
            let is_redacted = raw_ctx.get("privacyRedacted") == Some(&Value::Bool(true));
            let mode = raw_ctx
                .get("primaryFailureMode")
                .and_then(Value::as_str)
                .and_then(failure_mode_to_fix_kind);
            let request = read_trimmed(raw_ctx.get("request"), 4000);
            let primary_cluster =
                raw_ctx
                    .get("clusters")
                    .and_then(Value::as_array)
                    .and_then(|clusters| {
                        clusters.iter().find_map(|item| {
                            let obj = item.as_object()?;
                            let has_cluster_id = read_trimmed(obj.get("clusterId"), 120).is_some();
                            let has_mode = obj
                                .get("failureMode")
                                .and_then(Value::as_str)
                                .and_then(failure_mode_to_fix_kind)
                                .is_some();
                            let has_insight_type =
                                read_trimmed(obj.get("insightType"), 120).is_some();
                            (has_cluster_id && has_mode && has_insight_type).then_some(obj)
                        })
                    });
            if is_redacted && request.is_some() {
                if let (Some(kind), Some(primary)) = (mode, primary_cluster) {
                    let service_name = read_trimmed(raw_ctx.get("serviceName"), 160);
                    let resolved_service_id = match read_trimmed(raw_ctx.get("serviceId"), 100)
                        .as_deref()
                        .and_then(|id| uuid_of(Some(id)))
                    {
                        Some(id) => Some(id),
                        None => {
                            self.resolve_service_id_by_name(fix.project_id, service_name.as_deref())
                                .await?
                        }
                    };
                    let Some(service_id) = resolved_service_id else {
                        return Ok(Err(FixProductionVerdict::new(
                            FixProductionStatus::Unverifiable,
                            "This LLM quality fix has no telemetry service ID in its context, so post-deploy OpenTelemetry gen_ai.* spans cannot be measured.",
                        )));
                    };
                    let insight_ids: Vec<String> = raw_ctx
                        .get("insightIds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|id| read_trimmed(Some(id), 100))
                        .take(MAX_MARKED_INSIGHTS)
                        .collect();
                    let insight_id = read_trimmed(raw_ctx.get("primaryInsightId"), 100)
                        .or_else(|| read_trimmed(primary.get("insightId"), 100))
                        .or_else(|| insight_ids.first().cloned())
                        .and_then(|id| uuid_of(Some(&id)));
                    return Ok(Ok(LlmQualityWatchTarget {
                        kind,
                        service_id,
                        service_name,
                        model: read_trimmed(primary.get("model"), 160)
                            .or_else(|| read_trimmed(raw_ctx.get("model"), 160)),
                        operation_name: read_trimmed(primary.get("operationName"), 160)
                            .or_else(|| read_trimmed(raw_ctx.get("operationName"), 160)),
                        agent_name: read_trimmed(primary.get("agentName"), 160)
                            .or_else(|| read_trimmed(raw_ctx.get("agentName"), 160)),
                        provider: read_trimmed(primary.get("provider"), 160)
                            .or_else(|| read_trimmed(raw_ctx.get("provider"), 160)),
                        looped_tool_name: read_trimmed(primary.get("loopedToolName"), 160),
                        looped_signature_hash: read_safe_signature_hash(
                            primary.get("loopedSignatureHash"),
                        ),
                        tool_loop_mode: read_tool_loop_mode(primary.get("toolLoopMode")),
                        regression_driver: read_regression_driver(primary.get("regressionDriver")),
                        insight_id,
                        insight_ids: (!insight_ids.is_empty()).then_some(insight_ids),
                    }));
                }
            }
        }

        // Path 2: CodeRequest opened directly from an LLM AIInsight (#13209).
        let Some(insight_id) = ai_run.insight_id else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "This AI quality fix has neither a stored failure summary nor a linked LLM insight, so post-deploy improvement cannot be verified.",
            )));
        };

        let Some(insight) = self.read_insight(fix, insight_id).await? else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The originating LLM insight for this pull request is no longer available, so post-deploy improvement cannot be verified.",
            )));
        };
        let Some(evidence) = insight.evidence.as_ref() else {
            return Ok(Err(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The originating LLM insight for this pull request is no longer available, so post-deploy improvement cannot be verified.",
            )));
        };

        if insight.insight_type.as_deref() == Some(LLM_BAD_ANSWER_SPIKE) {
            if let Some(ev) = evidence.get("llmBadAnswer").and_then(Value::as_object) {
                let Some(service_id) = uuid_of(ev.get("serviceId").and_then(Value::as_str))
                    .or(insight.telemetry_service_id)
                else {
                    return Ok(Err(FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The originating bad-answer insight has no service ID, so post-deploy LLM spans cannot be measured.",
                    )));
                };
                return Ok(Ok(LlmQualityWatchTarget {
                    kind: LlmQualityFixKind::BadAnswerRate,
                    service_id,
                    service_name: read_trimmed(ev.get("serviceName"), 160).or(insight.service_name),
                    model: read_trimmed(ev.get("model"), 160),
                    operation_name: read_trimmed(ev.get("operationName"), 160),
                    agent_name: None,
                    provider: read_trimmed(ev.get("provider"), 160),
                    looped_tool_name: None,
                    looped_signature_hash: None,
                    tool_loop_mode: None,
                    regression_driver: None,
                    insight_id: Some(insight_id),
                    insight_ids: None,
                }));
            }
        }

        if insight.insight_type.as_deref() == Some(LLM_TOOL_LOOP) {
            if let Some(ev) = evidence.get("llmToolLoop").and_then(Value::as_object) {
                let Some(service_id) = uuid_of(ev.get("serviceId").and_then(Value::as_str))
                    .or(insight.telemetry_service_id)
                else {
                    return Ok(Err(FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The originating tool-loop insight has no service ID, so post-deploy LLM spans cannot be measured.",
                    )));
                };
                let first_tool = ev
                    .get("topLoopedTools")
                    .and_then(Value::as_array)
                    .and_then(|tools| tools.first());
                return Ok(Ok(LlmQualityWatchTarget {
                    kind: LlmQualityFixKind::ToolLoop,
                    service_id,
                    service_name: read_trimmed(ev.get("serviceName"), 160).or(insight.service_name),
                    model: read_trimmed(ev.get("model"), 160),
                    operation_name: None,
                    agent_name: read_trimmed(ev.get("agentName"), 160),
                    provider: read_trimmed(ev.get("provider"), 160),
                    looped_tool_name: read_trimmed(ev.get("loopedToolName"), 160)
                        .or_else(|| read_trimmed(first_tool.and_then(|t| t.get("toolName")), 160)),
                    looped_signature_hash: read_trimmed(ev.get("loopedSignatureHash"), 80).or_else(
                        || read_trimmed(first_tool.and_then(|t| t.get("signatureHash")), 80),
                    ),
                    tool_loop_mode: read_tool_loop_mode(ev.get("detectionMode")),
                    regression_driver: None,
                    insight_id: Some(insight_id),
                    insight_ids: None,
                }));
            }
        }

        if insight.insight_type.as_deref() == Some(LLM_COST_REGRESSION) {
            if let Some(ev) = evidence.get("llmCostRegression").and_then(Value::as_object) {
                let Some(service_id) = uuid_of(ev.get("serviceId").and_then(Value::as_str))
                    .or(insight.telemetry_service_id)
                else {
                    return Ok(Err(FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The originating LLM cost insight has no service ID, so post-deploy LLM spans cannot be measured.",
                    )));
                };
                return Ok(Ok(LlmQualityWatchTarget {
                    kind: LlmQualityFixKind::CostRegression,
                    service_id,
                    service_name: read_trimmed(ev.get("serviceName"), 160).or(insight.service_name),
                    model: read_trimmed(ev.get("model"), 160),
                    operation_name: read_trimmed(ev.get("operationName"), 160),
                    agent_name: None,
                    provider: read_trimmed(ev.get("provider"), 160),
                    looped_tool_name: None,
                    looped_signature_hash: None,
                    tool_loop_mode: None,
                    regression_driver: read_regression_driver(ev.get("regressionDriver")),
                    insight_id: Some(insight_id),
                    insight_ids: None,
                }));
            }
        }

        Ok(Err(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "The linked AI insight does not carry LLM quality, tool-loop, or cost regression evidence.",
        )))
    }

    async fn measure_llm_quality_window(
        &self,
        project_id: Uuid,
        target: &LlmQualityWatchTarget,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        version: Option<&str>,
    ) -> Result<LlmQualityMeasure, String> {
        if to <= from {
            return Ok(LlmQualityMeasure::default());
        }
        let settings = read_settings();

        match target.kind {
            LlmQualityFixKind::BadAnswerRate => {
                let stmt = build_bad_answer_window_statement(
                    project_id,
                    target.service_id,
                    from,
                    to,
                    target.model.as_deref(),
                    target.operation_name.as_deref(),
                    version,
                );
                let rows = self
                    .clickhouse
                    .query_statement_rows::<Value>(&stmt, &settings)
                    .await
                    .map_err(|e| e.to_string())?;
                let row = rows.first();
                let call_count = to_non_negative_int(row.and_then(|r| r.get("callCount")));
                let bad_answer_count = call_count.min(to_non_negative_int(
                    row.and_then(|r| r.get("badAnswerCount")),
                ));
                let bad_answer_rate_percent = if call_count > 0 {
                    round_to((bad_answer_count as f64 / call_count as f64) * 100.0, 2)
                } else {
                    0.0
                };
                let latency_span_count =
                    to_non_negative_int(row.and_then(|r| r.get("latencySpanCount")));
                let p99_latency_ms = round_to(
                    to_non_negative_float(row.and_then(|r| r.get("p99LatencyMs"))),
                    2,
                );
                let has_latency = latency_span_count > 0 && p99_latency_ms > 0.0;
                Ok(LlmQualityMeasure {
                    call_count,
                    bad_answer_count: Some(bad_answer_count),
                    bad_answer_rate_percent: Some(bad_answer_rate_percent),
                    p99_latency_ms: has_latency.then_some(p99_latency_ms),
                    latency_span_count: has_latency.then_some(latency_span_count),
                    ..Default::default()
                })
            }
            LlmQualityFixKind::ToolLoop => {
                let turns_stmt = build_tool_loop_turns_statement(
                    project_id,
                    target.service_id,
                    from,
                    to,
                    target.agent_name.as_deref(),
                    target.model.as_deref(),
                    version,
                );
                let convs_stmt = build_tool_loop_conversations_statement(
                    project_id,
                    target.service_id,
                    from,
                    to,
                    target.agent_name.as_deref(),
                    version,
                );
                let (turns_rows, convs_rows) = tokio::try_join!(
                    self.clickhouse
                        .query_statement_rows::<Value>(&turns_stmt, &settings),
                    self.clickhouse
                        .query_statement_rows::<Value>(&convs_stmt, &settings),
                )
                .map_err(|e| e.to_string())?;
                let turns_row = turns_rows.first();
                let conversation_count =
                    to_non_negative_int(turns_row.and_then(|r| r.get("conversationCount")));
                let call_count = to_non_negative_int(turns_row.and_then(|r| r.get("callCount")));
                let avg_turns_per_conversation = round_to(
                    to_non_negative_float(turns_row.and_then(|r| r.get("avgTurnsPerConversation"))),
                    2,
                );
                let latency_span_count =
                    to_non_negative_int(turns_row.and_then(|r| r.get("latencySpanCount")));
                let p99_latency_ms = round_to(
                    to_non_negative_float(turns_row.and_then(|r| r.get("p99LatencyMs"))),
                    2,
                );

                let target_tool_lower = target
                    .looped_tool_name
                    .as_deref()
                    .map(|s| s.trim().to_lowercase())
                    .unwrap_or_default();
                let mut looped_conversation_count = 0_u64;
                for raw_conv in &convs_rows {
                    let tool_names = raw_conv
                        .get("toolNames")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let sigs = raw_conv
                        .get("signatureHashes")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let has_args_list = raw_conv
                        .get("hasArgsList")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let start_nanos = raw_conv
                        .get("startNanos")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let mut calls = Vec::with_capacity(tool_names.len());
                    for index in 0..tool_names.len() {
                        let tool_name = tool_names
                            .get(index)
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if tool_name.is_empty() {
                            continue;
                        }
                        let signature_hash =
                            sigs.get(index).and_then(Value::as_str).map(str::to_string);
                        let has_arguments = to_non_negative_int(has_args_list.get(index)) == 1;
                        let start_time_unix_nano = to_non_negative_float(start_nanos.get(index));
                        calls.push(ToolCallObservation {
                            tool_name: tool_name.to_string(),
                            signature_hash,
                            has_arguments,
                            start_time_unix_nano,
                        });
                    }
                    let matches = analyze_conversation_tool_sequence(
                        &calls,
                        LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
                    );
                    let matched_target = if target_tool_lower.is_empty() {
                        !matches.is_empty()
                    } else {
                        matches
                            .iter()
                            .any(|m| m.tool_name.trim().to_lowercase() == target_tool_lower)
                    };
                    if matched_target {
                        looped_conversation_count += 1;
                    }
                }
                let effective_conversations = conversation_count.max(looped_conversation_count);
                let tool_loop_rate_percent = if effective_conversations > 0 {
                    round_to(
                        (looped_conversation_count as f64 / effective_conversations as f64) * 100.0,
                        2,
                    )
                } else {
                    0.0
                };
                let has_latency = latency_span_count > 0 && p99_latency_ms > 0.0;
                Ok(LlmQualityMeasure {
                    call_count,
                    conversation_count: Some(effective_conversations),
                    looped_conversation_count: Some(looped_conversation_count),
                    tool_loop_rate_percent: Some(tool_loop_rate_percent),
                    avg_turns_per_conversation: Some(avg_turns_per_conversation),
                    p99_latency_ms: has_latency.then_some(p99_latency_ms),
                    latency_span_count: has_latency.then_some(latency_span_count),
                    ..Default::default()
                })
            }
            LlmQualityFixKind::CostRegression => {
                let stmt = build_cost_regression_window_statement(
                    project_id,
                    target.service_id,
                    from,
                    to,
                    target.model.as_deref(),
                    target.operation_name.as_deref(),
                    version,
                );
                let rows = self
                    .clickhouse
                    .query_statement_rows::<Value>(&stmt, &settings)
                    .await
                    .map_err(|e| e.to_string())?;
                let row = rows.first();
                let call_count = to_non_negative_int(row.and_then(|r| r.get("callCount")));
                let conversation_count =
                    to_non_negative_int(row.and_then(|r| r.get("conversationCount")));
                let total_cost_usd = to_non_negative_float(row.and_then(|r| r.get("totalCostUsd")));
                let total_tokens = to_non_negative_float(row.and_then(|r| r.get("totalTokens")));
                let answer_call_count =
                    to_non_negative_int(row.and_then(|r| r.get("answerCallCount")));
                let bad_answer_count = answer_call_count.min(to_non_negative_int(
                    row.and_then(|r| r.get("badAnswerCount")),
                ));
                let latency_span_count =
                    to_non_negative_int(row.and_then(|r| r.get("latencySpanCount")));
                let p99_latency_ms = round_to(
                    to_non_negative_float(row.and_then(|r| r.get("p99LatencyMs"))),
                    2,
                );

                let avg_cost_per_call_usd = (call_count > 0).then(|| {
                    if total_cost_usd > 0.0 {
                        round_to(total_cost_usd / call_count as f64, 6)
                    } else {
                        0.0
                    }
                });
                let avg_tokens_per_call = (call_count > 0).then(|| {
                    if total_tokens > 0.0 {
                        round_to(total_tokens / call_count as f64, 2)
                    } else {
                        0.0
                    }
                });
                let avg_cost_per_conversation_usd = (conversation_count > 0).then(|| {
                    if total_cost_usd > 0.0 {
                        round_to(total_cost_usd / conversation_count as f64, 6)
                    } else {
                        0.0
                    }
                });
                let avg_tokens_per_conversation = (conversation_count > 0).then(|| {
                    if total_tokens > 0.0 {
                        round_to(total_tokens / conversation_count as f64, 2)
                    } else {
                        0.0
                    }
                });
                let bad_answer_rate_percent = (answer_call_count > 0).then(|| {
                    round_to(
                        (bad_answer_count as f64 / answer_call_count as f64) * 100.0,
                        2,
                    )
                });
                let has_latency = latency_span_count > 0 && p99_latency_ms > 0.0;
                Ok(LlmQualityMeasure {
                    call_count,
                    conversation_count: (conversation_count > 0).then_some(conversation_count),
                    bad_answer_count: bad_answer_rate_percent.map(|_| bad_answer_count),
                    bad_answer_rate_percent,
                    avg_cost_per_call_usd,
                    avg_tokens_per_call,
                    avg_cost_per_conversation_usd,
                    avg_tokens_per_conversation,
                    p99_latency_ms: has_latency.then_some(p99_latency_ms),
                    latency_span_count: has_latency.then_some(latency_span_count),
                    ..Default::default()
                })
            }
        }
    }
}
