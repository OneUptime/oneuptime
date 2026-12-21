//! ClickHouse SQL builders, row readers, parameter parsing, and route handlers.

use super::*;

// ============================================================================
// ClickHouse SQL Builders (LlmConversationService.ts + LlmCountedCallsSql.ts)
// ============================================================================

pub(super) const CONVERSATION_KEY_SQL: &str =
    "if(llmConversationId != '', concat('c:', llmConversationId), concat('t:', lower(traceId)))";
pub(super) const IS_ANSWER_SQL: &str =
    "(llmCallKind = 'answer' OR (llmCallKind = '' AND ifNull(llmRequestModel, '') != ''))";
pub(super) const IS_FAILED_SQL: &str = "(ifNull(statusCode, 0) = 2 OR has(llmIssues, 'failed'))";
pub(super) const HAS_PROBLEM_SQL: &str = "(ifNull(statusCode, 0) = 2 OR notEmpty(llmIssues))";

pub(super) const LLM_CARRIES_ANY_SQL: &str =
    "((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0) OR llmCost > 0)";
pub(super) const LLM_FIGURES_CARRIED_SQL: &str = "arrayFilter(carriedTag -> carriedTag != '', [if((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0), 't', ''), if(llmCost > 0, 'c', '')])";

pub(super) fn issue_condition_sql(issue: LlmAnswerIssue) -> String {
    match issue {
        LlmAnswerIssue::Failed => IS_FAILED_SQL.to_string(),
        other => format!("has(llmIssues, '{}')", other.as_str()),
    }
}

pub(super) fn issue_count_sql(issue: LlmAnswerIssue) -> String {
    format!("countIf({})", issue_condition_sql(issue))
}

pub(super) struct SpanScope<'a> {
    pub(super) db: &'a str,
    pub(super) project_id: &'a str,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) includes_end: bool,
    pub(super) service_filter: &'a TelemetryServiceFilter,
}

pub(super) fn append_span_scope(stmt: &mut Statement, scope: &SpanScope<'_>) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, scope.project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(scope.start),
    );
    stmt.push_sql(if scope.includes_end {
        " AND startTime <= "
    } else {
        " AND startTime < "
    });
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(scope.end),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    scope
        .service_filter
        .append_to_statement(stmt, "primaryEntityId");
}

pub(super) fn append_carrier_where(stmt: &mut Statement, scope: &SpanScope<'_>) {
    let win_start = scope.start - Duration::milliseconds(LLM_CARRIER_WINDOW_BEFORE_MS);
    let win_end = scope.end + Duration::milliseconds(LLM_CARRIER_WINDOW_AFTER_MS);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, scope.project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(win_start),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(win_end),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    scope
        .service_filter
        .append_to_statement(stmt, "primaryEntityId");
    stmt.push_sql(" AND ");
    stmt.push_sql(LLM_CARRIES_ANY_SQL);
}

pub(super) fn append_counted_column(
    stmt: &mut Statement,
    scope: &SpanScope<'_>,
    column: &str,
    tag: &str,
) {
    stmt.push_sql("if((cityHash64(traceId, spanId, '");
    stmt.push_sql(tag);
    stmt.push_sql("') IN (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin(");
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(")) FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND ifNull(parentSpanId, '') != '' AND ifNull(parentSpanId, '') != spanId) OR \
         (llmCallKind = 'agent' AND cityHash64(traceId, spanId, '",
    );
    stmt.push_sql(tag);
    stmt.push_sql(
        "') IN (SELECT cityHash64(runTraceId, runSpanId, runFigure) FROM \
         (SELECT cityHash64(traceId) AS innerTraceHash, startTimeUnixNano AS innerStart, arrayJoin(",
    );
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(") AS innerFigure FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind != 'agent' AND cityHash64(traceId) IN (SELECT cityHash64(traceId) FROM ",
    );
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind = 'agent')) AS innerCall INNER JOIN \
         (SELECT cityHash64(traceId) AS runTraceHash, traceId AS runTraceId, spanId AS runSpanId, \
         startTimeUnixNano AS runStart, endTimeUnixNano AS runEnd, arrayJoin(",
    );
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(") AS runFigure FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind = 'agent') AS agentRun \
         ON innerCall.innerTraceHash = agentRun.runTraceHash AND innerCall.innerFigure = agentRun.runFigure \
         WHERE innerCall.innerStart >= agentRun.runStart AND innerCall.innerStart <= agentRun.runEnd))), 0, ",
    );
    stmt.push_sql(column);
    stmt.push_sql(")");
}

pub(super) fn append_counted_sums(stmt: &mut Statement, scope: &SpanScope<'_>, prefix: &str) {
    stmt.push_sql("sum(");
    append_counted_column(stmt, scope, "llmCost", "c");
    stmt.push_sql(&format!(") AS {prefix}costUsd, sum("));
    append_counted_column(stmt, scope, "llmInputTokens", "t");
    stmt.push_sql(&format!(") AS {prefix}inputTokens, sum("));
    append_counted_column(stmt, scope, "llmOutputTokens", "t");
    stmt.push_sql(&format!(") AS {prefix}outputTokens, "));
}

pub(super) struct ListFilters {
    pub(super) model: Option<String>,
    pub(super) person: Option<String>,
    pub(super) search: Option<String>,
    pub(super) issue: Option<LlmIssueFilter>,
    pub(super) sort: LlmConversationSort,
    pub(super) limit: usize,
    pub(super) skip: usize,
}

pub(super) fn ilike_pattern(text: &str) -> String {
    format!("%{}%", escape_ilike_pattern(text))
}

pub(super) fn append_list_having(stmt: &mut Statement, filters: &ListFilters, include_issue: bool) {
    let mut count = 0usize;
    let push_sep = |stmt: &mut Statement, count: &mut usize| {
        if *count == 0 {
            stmt.push_sql(" HAVING ");
        } else {
            stmt.push_sql(" AND ");
        }
        *count += 1;
    };

    if let Some(ref model) = filters.model {
        push_sep(stmt, &mut count);
        stmt.push_sql("countIf(ifNull(llmRequestModel, '') = ");
        stmt.push_text_param(model, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmResponseModel, '') = ");
        stmt.push_text_param(model, ParamOptions::plain());
        stmt.push_sql(") > 0");
    }

    if let Some(ref person) = filters.person {
        let pat = ilike_pattern(person);
        push_sep(stmt, &mut count);
        stmt.push_sql("countIf(ifNull(llmUserEmail, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserId, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(") > 0");
    }

    if let Some(ref search) = filters.search {
        let pat = ilike_pattern(search);
        push_sep(stmt, &mut count);
        stmt.push_sql("(countIf(llmUserMessagePreview ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserEmail, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserId, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmRequestModel, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmAgentName, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(") > 0 OR conversationKey ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(")");
    }

    if include_issue {
        if let Some(issue_filter) = filters.issue {
            push_sep(stmt, &mut count);
            match issue_filter {
                LlmIssueFilter::Any => {
                    stmt.push_sql(&format!("countIf({HAS_PROBLEM_SQL}) > 0"));
                }
                LlmIssueFilter::One(issue) => {
                    stmt.push_sql(&format!("{} > 0", issue_count_sql(issue)));
                }
            }
        }
    }
}

pub(super) fn build_list_statement(scope: &SpanScope<'_>, filters: &ListFilters) -> Statement {
    let issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| format!("{} AS {}", issue_count_sql(i), i.count_alias()))
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql(format!(
        "SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         any(llmConversationId) AS conversationId, \
         argMin(traceId, startTimeUnixNano) AS firstTraceId, \
         intDiv(min(startTimeUnixNano), {NANOS_PER_MILLI}) AS startedAtMs, \
         intDiv(max(endTimeUnixNano), {NANOS_PER_MILLI}) AS endedAtMs, \
         count() AS callCount, \
         countIf({IS_ANSWER_SQL}) AS answerCount, "
    ));
    append_counted_sums(&mut stmt, scope, "");
    stmt.push_sql(&format!(
        "{issue_cols}, \
         maxIf(toFloat64(durationUnixNano), {IS_ANSWER_SQL}) AS slowestAnswerNano, \
         argMinIf(llmUserMessagePreview, startTimeUnixNano, llmUserMessagePreview != '') AS title, \
         groupUniqArrayIf(5)(ifNull(llmRequestModel, ''), ifNull(llmRequestModel, '') != '') AS models, \
         groupUniqArrayIf(5)("
    ));
    append_llm_person_sql(&mut stmt);
    stmt.push_sql(", ");
    append_llm_person_sql(&mut stmt);
    stmt.push_sql(
        " != '') AS people, \
         groupUniqArray(5)(primaryEntityId) AS serviceIds, \
         groupUniqArrayIf(5)(ifNull(llmAgentName, ''), ifNull(llmAgentName, '') != '') AS agents \
         FROM ",
    );
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);
    stmt.push_sql(" GROUP BY conversationKey");
    append_list_having(&mut stmt, filters, true);
    stmt.push_sql(&format!(
        " ORDER BY {} LIMIT {} OFFSET {}",
        filters.sort.order_by_sql(),
        filters.limit + 1,
        filters.skip,
    ));
    stmt
}

pub(super) fn build_summary_statement(scope: &SpanScope<'_>, filters: &ListFilters) -> Statement {
    let inner_issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| format!("{} AS inner_{}", issue_count_sql(i), i.count_alias()))
        .collect::<Vec<_>>()
        .join(", ");
    let outer_issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| {
            format!(
                "countIf(inner_{} > 0) AS {}Conversations",
                i.count_alias(),
                i.count_alias()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql(format!(
        "SELECT count() AS conversationCount, \
         sum(inner_callCount) AS callCount, \
         sum(inner_answerCount) AS answerCount, \
         sum(inner_problemCallCount) AS problemCallCount, \
         countIf(inner_problemCallCount > 0) AS problemConversationCount, \
         {outer_issue_cols}, \
         sum(inner_costUsd) AS costUsd, \
         sum(inner_inputTokens) AS inputTokens, \
         sum(inner_outputTokens) AS outputTokens, \
         quantilesMerge(0.5, 0.95)(inner_answerLatencyState) AS answerLatencyNano \
         FROM (SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         count() AS inner_callCount, \
         countIf({IS_ANSWER_SQL}) AS inner_answerCount, \
         countIf({HAS_PROBLEM_SQL}) AS inner_problemCallCount, \
         {inner_issue_cols}, "
    ));
    append_counted_sums(&mut stmt, scope, "inner_");
    stmt.push_sql(&format!(
        "quantilesStateIf(0.5, 0.95)(toFloat64(durationUnixNano), {IS_ANSWER_SQL}) AS inner_answerLatencyState \
         FROM "
    ));
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);
    stmt.push_sql(" GROUP BY conversationKey");
    append_list_having(&mut stmt, filters, false);
    stmt.push_sql(")");
    stmt
}

pub(super) fn build_calls_statement(scope: &SpanScope<'_>, key: &LlmConversationKey) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT spanId, traceId, ifNull(parentSpanId, '') AS parentSpanId, ifNull(name, '') AS name, \
         intDiv(startTimeUnixNano, {NANOS_PER_MILLI}) AS startMs, \
         intDiv(endTimeUnixNano, {NANOS_PER_MILLI}) AS endMs, \
         ifNull(statusCode, 0) AS statusCode, ifNull(statusMessage, '') AS statusMessage, \
         llmCallKind, ifNull(llmOperation, '') AS llmOperation, \
         ifNull(llmRequestModel, '') AS llmRequestModel, ifNull(llmResponseModel, '') AS llmResponseModel, \
         ifNull(llmSystem, '') AS llmSystem, ifNull(llmAgentName, '') AS llmAgentName, \
         ifNull(llmToolName, '') AS llmToolName, \
         llmInputTokens, llmOutputTokens, llmCost, llmIssues, \
         ifNull(llmUserEmail, '') AS llmUserEmail, ifNull(llmUserId, '') AS llmUserId, \
         primaryEntityId, attributes, events \
         FROM "
    ));
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);

    match key.kind {
        LlmConversationKeyKind::Conversation => {
            stmt.push_sql(" AND llmConversationId = ");
            stmt.push_text_param(&key.value, ParamOptions::plain());
        }
        LlmConversationKeyKind::Request => {
            stmt.push_sql(" AND traceId = ");
            stmt.push_text_param(&key.value, ParamOptions::plain());
            stmt.push_sql(" AND llmConversationId = ''");
        }
    }

    stmt.push_sql(&format!(
        " ORDER BY startTimeUnixNano ASC LIMIT {}",
        LLM_CONVERSATION_MAX_CALLS + 1
    ));
    stmt
}

pub(super) fn build_answer_count_statement(
    scope: &SpanScope<'_>,
    issues: &[LlmAnswerIssue],
    slow_answer_ms: Option<i64>,
    model: Option<&str>,
) -> Statement {
    let mut stmt = Statement::from_sql(format!("SELECT countIf({IS_ANSWER_SQL}) AS answerCount, "));
    let has_slow = slow_answer_ms.is_some_and(|ms| ms > 0);
    if issues.is_empty() && !has_slow {
        stmt.push_sql("toUInt64(0) AS badAnswerCount");
    } else {
        stmt.push_sql(&format!("countIf({IS_ANSWER_SQL} AND ("));
        let mut first = true;
        for &issue in issues {
            if !first {
                stmt.push_sql(" OR ");
            }
            first = false;
            stmt.push_sql(&issue_condition_sql(issue));
        }
        if let Some(ms) = slow_answer_ms.filter(|&m| m > 0) {
            if !first {
                stmt.push_sql(" OR ");
            }
            let nanos = i128::from(ms) * 1_000_000;
            stmt.push_sql("durationUnixNano > ");
            stmt.push_param(ChParamType::Int64, nanos.to_string());
        }
        stmt.push_sql(")) AS badAnswerCount");
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);

    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        stmt.push_sql(" AND (ifNull(llmRequestModel, '') = ");
        stmt.push_text_param(m, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmResponseModel, '') = ");
        stmt.push_text_param(m, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt
}

pub(super) fn append_log_events_where(
    stmt: &mut Statement,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
    event_names: &[&str],
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND retentionDate >= now() AND (");
    for (idx, w) in windows.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        let s_dt = Utc
            .timestamp_millis_opt(w.start_ms)
            .single()
            .unwrap_or_else(Utc::now);
        let e_dt = Utc
            .timestamp_millis_opt(w.end_ms)
            .single()
            .unwrap_or_else(Utc::now);
        stmt.push_sql("(time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(s_dt));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(e_dt));
        stmt.push_sql(" AND ifNull(traceId, '') IN (");
        stmt.push_text_in_list(&w.trace_ids, false);
        stmt.push_sql("))");
    }
    let event_vec: Vec<String> = event_names.iter().map(|&s| s.to_string()).collect();
    let details_attrs: Vec<String> = LLM_INFERENCE_DETAILS_CONTENT_ATTRS
        .iter()
        .map(|&s| s.to_string())
        .collect();
    stmt.push_sql(") AND (attributes[");
    stmt.push_text_param(LLM_LOG_EVENT_NAME_ATTR, ParamOptions::plain());
    stmt.push_sql("] IN (");
    stmt.push_text_in_list(&event_vec, false);
    stmt.push_sql(") OR (attributes[");
    stmt.push_text_param(LLM_LOG_EVENT_NAME_ATTR, ParamOptions::plain());
    stmt.push_sql("] = '' AND hasAny(attributeKeys, ");
    stmt.push_text_array_param(&details_attrs, ParamOptions::plain());
    stmt.push_sql(")))");
    log_filter.append_to_statement(stmt, "primaryEntityId");
}

pub(super) fn build_log_events_statement(
    db: &str,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
    span_ids: &[String],
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT ifNull(traceId, '') AS traceId, ifNull(spanId, '') AS spanId, \
         toString(timeUnixNano) AS timeUnixNano, \
         toString(ifNull(observedTimeUnixNano, 0)) AS observedTimeUnixNano, \
         toString(_part_offset) AS rowOffset, attributes, \
         if(length(ifNull(body, '')) > {LLM_MESSAGE_MAX_JSON_LENGTH}, '', ifNull(body, '')) AS body \
         FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3");
    append_log_events_where(
        &mut stmt,
        project_id,
        windows,
        log_filter,
        LLM_CONTENT_EVENT_NAMES,
    );
    if !span_ids.is_empty() {
        let lower_ids: Vec<String> = span_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
        stmt.push_sql(" AND (lower(ifNull(spanId, '')) IN (");
        stmt.push_text_in_list(&lower_ids, false);
        stmt.push_sql(") OR ifNull(spanId, '') = '')");
    }
    stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {}",
        LLM_LOG_EVENT_MAX_RECORDS + 1
    ));
    stmt
}

pub(super) fn build_log_titles_statement(
    db: &str,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT ifNull(traceId, '') AS traceId, ifNull(spanId, '') AS spanId, \
         toString(timeUnixNano) AS timeUnixNano, \
         toString(ifNull(observedTimeUnixNano, 0)) AS observedTimeUnixNano, \
         toString(_part_offset) AS rowOffset, attributes, \
         if(length(ifNull(body, '')) > {LLM_MESSAGE_MAX_JSON_LENGTH}, '', ifNull(body, '')) AS body \
         FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3");
    append_log_events_where(
        &mut stmt,
        project_id,
        windows,
        log_filter,
        LLM_TITLE_EVENT_NAMES,
    );
    stmt.push_sql(&format!(
        " ORDER BY time ASC LIMIT {LLM_LOG_EVENT_TITLE_RECORDS_PER_TRACE} BY traceId LIMIT {LLM_LOG_EVENT_MAX_RECORDS}"
    ));
    stmt
}

// ============================================================================
// JSON Row Readers & Converters
// ============================================================================

pub(super) fn json_f64(obj: &Map<String, Value>, key: &str) -> f64 {
    obj.get(key)
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_i64().map(|n| n as f64))
                .or_else(|| v.as_u64().map(|n| n as f64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

pub(super) fn json_opt_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    if let Some(s) = v.as_str() {
        if s.trim().is_empty() {
            return None;
        }
        return s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    }
    v.as_f64()
        .or_else(|| v.as_i64().map(|n| n as f64))
        .or_else(|| v.as_u64().map(|n| n as f64))
        .filter(|n| n.is_finite())
}

pub(super) fn json_i64(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                .or_else(|| {
                    v.as_f64()
                        .filter(|n| n.is_finite())
                        .map(|n| n.trunc() as i64)
                })
        })
        .unwrap_or(0)
}

pub(super) fn json_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn json_string_array(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .take(50)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn read_issue_columns(obj: &Map<String, Value>, suffix: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for issue in ALL_ISSUES {
        let col = format!("{}{suffix}", issue.count_alias());
        let val = json_i64(obj, &col).max(0);
        out.insert(issue.as_str().to_string(), json!(val));
    }
    out
}

pub(super) fn format_epoch_ms_iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) fn extract_partial_json_message_text(raw: &str) -> Option<String> {
    let search_from = raw
        .find("\"role\":\"user\"")
        .or_else(|| raw.find("\"role\": \"user\""))
        .unwrap_or(0);
    let slice = raw.get(search_from..)?;
    for key in ["\"content\"", "\"text\""] {
        let mut offset = 0usize;
        while let Some(pos) = slice.get(offset..).and_then(|s| s.find(key)) {
            let after_key = slice.get(offset + pos + key.len()..)?;
            let after_ws = after_key.trim_start();
            if let Some(after_colon) = after_ws.strip_prefix(':') {
                let after_ws2 = after_colon.trim_start();
                if let Some(quoted) = after_ws2.strip_prefix('"') {
                    let mut out = String::new();
                    let mut chars = quoted.chars();
                    while let Some(ch) = chars.next() {
                        if ch == '"' {
                            break;
                        }
                        if ch == '\\' {
                            match chars.next() {
                                Some('n') => out.push('\n'),
                                Some('r') => out.push('\r'),
                                Some('t') => out.push('\t'),
                                Some('"') => out.push('"'),
                                Some('\\') => out.push('\\'),
                                Some('/') => out.push('/'),
                                Some(other) => out.push(other),
                                None => break,
                            }
                        } else {
                            out.push(ch);
                        }
                    }
                    if !out.trim().is_empty() {
                        return Some(out);
                    }
                }
            }
            offset += pos + key.len();
        }
    }
    None
}

/// Cleans a `llmUserMessagePreview` column value into a display title.
///
/// Normally `llmUserMessagePreview` already holds plain user prompt text,
/// but if an ingest pipeline stored raw serialized `gen_ai.input.messages`
/// JSON (complete or truncated at 300 chars), this extracts the first user
/// question cleanly instead of displaying raw JSON in the list UI.
pub fn normalize_preview_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            let messages = normalize_messages(&parsed, "user", LLM_MESSAGE_MAX_JSON_LENGTH);
            if let Some(msg) = messages
                .iter()
                .find(|m| is_question(m))
                .or_else(|| messages.iter().find(|m| !message_text(m).trim().is_empty()))
            {
                let text = message_text(msg);
                let title = first_line_title(&text, LLM_TRANSCRIPT_TITLE_LENGTH);
                if !title.is_empty() {
                    return title;
                }
            }
        } else if trimmed.contains("\"role\"")
            && (trimmed.contains("\"content\"") || trimmed.contains("\"text\""))
        {
            if let Some(extracted) = extract_partial_json_message_text(trimmed) {
                let title = first_line_title(&extracted, LLM_TRANSCRIPT_TITLE_LENGTH);
                if !title.is_empty() {
                    return title;
                }
            }
        }
    }
    trimmed.to_string()
}

pub(super) fn row_to_list_item(row: &Value) -> Option<LlmConversationListItem> {
    let obj = row.as_object()?;
    let key = LlmConversationKey::decode(obj.get("conversationKey").and_then(Value::as_str))?;
    let started_ms = json_i64(obj, "startedAtMs");
    let ended_ms = json_i64(obj, "endedAtMs").max(started_ms);
    let slowest_nano = json_f64(obj, "slowestAnswerNano").max(0.0);

    Some(LlmConversationListItem {
        key: key.encode(),
        kind: key.kind,
        conversation_id: match key.kind {
            LlmConversationKeyKind::Conversation => key.value,
            LlmConversationKeyKind::Request => String::new(),
        },
        trace_id: json_str(obj, "firstTraceId"),
        title: normalize_preview_title(&json_str(obj, "title")),
        started_at: format_epoch_ms_iso(started_ms),
        ended_at: format_epoch_ms_iso(ended_ms),
        duration_ms: (ended_ms - started_ms).max(0),
        call_count: json_i64(obj, "callCount").max(0),
        answer_count: json_i64(obj, "answerCount").max(0),
        cost_usd: json_f64(obj, "costUsd"),
        input_tokens: json_i64(obj, "inputTokens").max(0),
        output_tokens: json_i64(obj, "outputTokens").max(0),
        issue_counts: read_issue_columns(obj, ""),
        slowest_answer_ms: (slowest_nano / 1_000_000.0).round() as i64,
        models: json_string_array(obj, "models"),
        people: json_string_array(obj, "people"),
        service_ids: json_string_array(obj, "serviceIds"),
        agents: json_string_array(obj, "agents"),
    })
}

pub(super) fn row_to_summary(row: Option<&Value>) -> LlmConversationSummary {
    let empty = Map::new();
    let obj = row.and_then(Value::as_object).unwrap_or(&empty);
    let answer_count = json_i64(obj, "answerCount").max(0);
    let latency = obj.get("answerLatencyNano").and_then(Value::as_array);
    let to_ms = |idx: usize| -> Option<i64> {
        if answer_count == 0 {
            return None;
        }
        let nano = json_opt_f64(latency.and_then(|arr| arr.get(idx)))?;
        Some((nano / 1_000_000.0).round() as i64)
    };
    LlmConversationSummary {
        conversation_count: json_i64(obj, "conversationCount").max(0),
        call_count: json_i64(obj, "callCount").max(0),
        answer_count,
        problem_call_count: json_i64(obj, "problemCallCount").max(0),
        problem_conversation_count: json_i64(obj, "problemConversationCount").max(0),
        issue_conversation_counts: read_issue_columns(obj, "Conversations"),
        cost_usd: json_f64(obj, "costUsd"),
        input_tokens: json_i64(obj, "inputTokens").max(0),
        output_tokens: json_i64(obj, "outputTokens").max(0),
        median_answer_ms: to_ms(0),
        p95_answer_ms: to_ms(1),
    }
}

pub(super) fn parse_events_field(val: Option<&Value>) -> Vec<Value> {
    match val {
        Some(Value::Array(arr)) => arr.clone(),
        Some(Value::String(s)) if !s.trim().is_empty() => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Converts a raw ClickHouse `SpanItemV3` JSON row into an [`LlmConversationCall`].
pub fn row_to_call(row: &Value) -> LlmConversationCall {
    let empty = Map::new();
    let obj = row.as_object().unwrap_or(&empty);
    let events = parse_events_field(obj.get("events"));
    let content = read_call_content(obj.get("attributes"), &events);
    let status_is_error = json_i64(obj, "statusCode") == 2;
    let mut issues = LlmAnswerIssue::from_values(obj.get("llmIssues"));
    if status_is_error && !issues.contains(&LlmAnswerIssue::Failed) {
        issues.insert(0, LlmAnswerIssue::Failed);
    }

    let response_model = json_str(obj, "llmResponseModel");
    let request_model = json_str(obj, "llmRequestModel");
    let model = if !response_model.is_empty() {
        response_model
    } else {
        request_model
    };
    let operation = json_str(obj, "llmOperation");
    let tool_name = json_str(obj, "llmToolName");
    let agent_name = json_str(obj, "llmAgentName");
    let kind = LlmCallKind::from_stored(&json_str(obj, "llmCallKind"))
        .unwrap_or_else(|| LlmCallKind::infer(&operation, &model, &tool_name, &agent_name));

    let user_label = read_llm_call_person(
        obj.get("llmUserEmail").and_then(Value::as_str),
        obj.get("llmUserId").and_then(Value::as_str),
    );

    LlmConversationCall {
        span_id: json_str(obj, "spanId"),
        trace_id: json_str(obj, "traceId"),
        parent_span_id: json_str(obj, "parentSpanId"),
        name: json_str(obj, "name"),
        start_ms: json_i64(obj, "startMs"),
        end_ms: json_i64(obj, "endMs"),
        status_is_error,
        status_message: json_str(obj, "statusMessage"),
        kind,
        model,
        provider: json_str(obj, "llmSystem"),
        agent_name,
        tool_name,
        input_tokens: json_i64(obj, "llmInputTokens"),
        output_tokens: json_i64(obj, "llmOutputTokens"),
        cost_usd: json_f64(obj, "llmCost"),
        issues,
        user_label,
        service_id: json_str(obj, "primaryEntityId"),
        content,
    }
}

pub(super) fn row_to_log_record(row: &Value) -> LlmLogEventRecord {
    let empty = Map::new();
    let obj = row.as_object().unwrap_or(&empty);
    LlmLogEventRecord {
        trace_id: json_str(obj, "traceId"),
        span_id: json_str(obj, "spanId"),
        time_unix_nano: obj
            .get("timeUnixNano")
            .map(scalar_to_string)
            .unwrap_or_default(),
        observed_time_unix_nano: obj
            .get("observedTimeUnixNano")
            .map(scalar_to_string)
            .unwrap_or_default(),
        row_offset: obj
            .get("rowOffset")
            .map(scalar_to_string)
            .unwrap_or_default(),
        attributes: obj
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        body: json_str(obj, "body"),
    }
}

// ============================================================================
// Request Parameter Parsing & Scope Helpers
// ============================================================================

pub(super) fn read_filter_text(body: &Map<String, Value>, key: &str) -> Option<String> {
    let raw = body.get(key).and_then(Value::as_str)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed
        .chars()
        .take(LLM_CONVERSATION_MAX_FILTER_LENGTH)
        .collect();
    Some(truncated)
}

pub(super) fn read_issue_filter(body: &Map<String, Value>) -> Option<LlmIssueFilter> {
    let raw = body.get("issue").and_then(Value::as_str)?;
    if raw == "any" {
        return Some(LlmIssueFilter::Any);
    }
    LlmAnswerIssue::from_str_opt(raw).map(LlmIssueFilter::One)
}

pub(super) fn clamp_usize(val: Option<&Value>, fallback: usize, min: usize, max: usize) -> usize {
    let parsed = val.and_then(|v| {
        v.as_i64()
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            })
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    });
    match parsed {
        Some(n) => {
            if n < min as i64 {
                min
            } else if n > max as i64 {
                max
            } else {
                n as usize
            }
        }
        None => fallback,
    }
}

pub(super) fn read_body_date(val: Option<&Value>, fallback: DateTime<Utc>) -> DateTime<Utc> {
    val.and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(fallback)
}

pub(super) fn read_service_ids(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let arr = body.get(key).and_then(Value::as_array)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in arr {
        let raw = entry.as_str().or_else(|| {
            entry
                .as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
        });
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            if seen.insert(s.to_string()) {
                out.push(s.to_string());
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

pub(super) fn read_valid_uuid_service_ids(
    body: &Map<String, Value>,
    key: &str,
) -> Option<Vec<String>> {
    let ids = read_service_ids(body, key)?;
    let valid: Vec<String> = ids
        .into_iter()
        .filter(|s| Uuid::parse_str(s).is_ok())
        .collect();
    (!valid.is_empty()).then_some(valid)
}

pub(super) async fn get_conversation_log_scope(
    headers: &RequestCaller,
    raw_body: &Value,
) -> Result<Option<TelemetryReadScope>, AnalyticsApiError> {
    match authorize_guarded_read(headers, Some(raw_body), "LogItemV3", "Invalid Project ID").await {
        Ok((_project_id, scope)) => {
            if scope
                .normalized_readable_ids()
                .is_some_and(|ids| ids.is_empty())
            {
                Ok(None)
            } else {
                Ok(Some(scope))
            }
        }
        Err(AnalyticsApiError::NotAuthorized(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

pub(super) fn log_event_query_settings() -> QuerySettings {
    let mut s = QuerySettings::interactive();
    s.max_execution_time_secs = Some(LLM_LOG_EVENT_TIMEOUT_SECS);
    s
}

// ============================================================================
// Route Handlers
// ============================================================================

/// `POST /telemetry/llm/conversations`: lists AI conversations grouped by
/// `c:<llmConversationId>` or `t:<traceId>`, with optional summary & per-issue
/// counts, plus best-effort GenAI log-event title backfill.
pub(crate) async fn llm_conversations(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);
    let now = Utc::now();
    let end = read_body_date(body.get("endTime"), now);
    let start = read_body_date(body.get("startTime"), end - Duration::days(7));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must be before endTime".into(),
        ));
    }

    let requested_services = read_service_ids(body, "serviceIds");
    let service_filter = span_scope.to_service_filter(requested_services.as_deref(), None);
    let log_scope = get_conversation_log_scope(&headers, &raw_body).await?;

    let filters = ListFilters {
        model: read_filter_text(body, "model"),
        person: read_filter_text(body, "person"),
        search: read_filter_text(body, "search"),
        issue: read_issue_filter(body),
        sort: LlmConversationSort::from_value(body.get("sort")),
        limit: clamp_usize(
            body.get("limit"),
            LLM_CONVERSATION_PAGE_SIZE,
            1,
            LLM_CONVERSATION_MAX_PAGE_SIZE,
        ),
        skip: clamp_usize(body.get("skip"), 0, 0, LLM_CONVERSATION_MAX_SKIP),
    };
    let include_summary = body.get("includeSummary").and_then(Value::as_bool) == Some(true);

    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: true,
        service_filter: &service_filter,
    };

    let list_stmt = build_list_statement(&scope, &filters);
    let summary_stmt = include_summary.then(|| build_summary_statement(&scope, &filters));
    let settings = QuerySettings::interactive();

    let (page_rows, summary_rows) = match summary_stmt {
        Some(ref s_stmt) => {
            let (l_res, s_res) = tokio::join!(
                state
                    .client
                    .query_statement_json_values(&list_stmt, &settings),
                state.client.query_statement_json_values(s_stmt, &settings),
            );
            (l_res?, Some(s_res?))
        }
        None => (
            state
                .client
                .query_statement_json_values(&list_stmt, &settings)
                .await?,
            None,
        ),
    };

    let has_more = page_rows.len() > filters.limit;
    let mut conversations: Vec<LlmConversationListItem> = page_rows
        .iter()
        .take(filters.limit)
        .filter_map(row_to_list_item)
        .collect();

    // Best-effort title backfill from GenAI log events for untitled rows.
    if let Some(ref l_scope) = log_scope {
        let untitled_indices: Vec<usize> = conversations
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.title.is_empty()
                    && !c.trace_id.is_empty()
                    && c.service_ids.iter().any(|sid| l_scope.is_readable(sid))
            })
            .map(|(i, _)| i)
            .collect();

        if !untitled_indices.is_empty() {
            let title_calls: Vec<LlmLogEventCall> = untitled_indices
                .iter()
                .filter_map(|&idx| {
                    let c = &conversations[idx];
                    let started_ms = DateTime::parse_from_rfc3339(&c.started_at)
                        .ok()?
                        .timestamp_millis();
                    Some(LlmLogEventCall {
                        span_id: String::new(),
                        trace_id: c.trace_id.clone(),
                        start_ms: started_ms,
                        end_ms: started_ms.saturating_add(LLM_LOG_EVENT_TITLE_CALLS_MS),
                        is_model_call: true,
                    })
                })
                .collect();
            let windows = get_log_event_windows(&title_calls, LLM_LOG_EVENT_MAX_WINDOWS);
            if !windows.is_empty() {
                let log_filter = l_scope.to_service_filter(None, None);
                let title_stmt = build_log_titles_statement(
                    state.client.database(),
                    &project_id,
                    &windows,
                    &log_filter,
                );
                match state
                    .client
                    .query_statement_json_values(&title_stmt, &log_event_query_settings())
                    .await
                {
                    Ok(log_rows) => {
                        let mut by_trace: HashMap<String, Vec<LlmLogEventRecord>> = HashMap::new();
                        for r in &log_rows {
                            let rec = row_to_log_record(r);
                            let tid = rec.trace_id.to_ascii_lowercase();
                            by_trace.entry(tid).or_default().push(rec);
                        }
                        for idx in untitled_indices {
                            let tid = conversations[idx].trace_id.to_ascii_lowercase();
                            if let Some(recs) = by_trace.get(&tid) {
                                let title = title_from_log_records(recs);
                                if !title.is_empty() {
                                    conversations[idx].title = title;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            "Could not read conversation titles from GenAI log events: {err}"
                        );
                    }
                }
            }
        }
    }

    let summary = summary_rows
        .as_ref()
        .map(|rows| row_to_summary(rows.first()));
    let resp = LlmConversationListResponse {
        summary,
        conversations,
        has_more,
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}

/// `POST /telemetry/llm/conversation`: fetches all spans of one conversation
/// (`key: "c:<conversationId>"` or `"t:<32-hex-traceId>"`), backfills missing
/// prompt/answer content from GenAI log events when needed & permitted, and
/// returns the deduplicated transcript.
pub(crate) async fn llm_conversation(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);
    let key = LlmConversationKey::decode(body.get("key").and_then(Value::as_str))
        .ok_or_else(|| AnalyticsApiError::BadData("This is not a conversation.".into()))?;

    let now = Utc::now();
    let hint_start = body
        .get("startTime")
        .filter(|v| v.is_string())
        .map(|v| read_body_date(Some(v), now));
    let hint_end = body
        .get("endTime")
        .filter(|v| v.is_string())
        .map(|v| read_body_date(Some(v), now));

    let pad = Duration::milliseconds(LLM_CONVERSATION_HINT_PADDING_MS);
    let start = match hint_start {
        Some(s) => s - pad,
        None => now - Duration::milliseconds(LLM_CONVERSATION_DEFAULT_LOOKBACK_MS),
    };
    let end = match hint_end {
        Some(e) => (e + pad).min(now + pad),
        None => now,
    };
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must be before endTime".into(),
        ));
    }

    let service_filter = span_scope.to_service_filter(None, None);
    let log_scope = get_conversation_log_scope(&headers, &raw_body).await?;

    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: true,
        service_filter: &service_filter,
    };
    let calls_stmt = build_calls_statement(&scope, &key);
    let rows = state
        .client
        .query_statement_json_values(&calls_stmt, &QuerySettings::interactive())
        .await?;

    let truncated = rows.len() > LLM_CONVERSATION_MAX_CALLS;
    let mut calls: Vec<LlmConversationCall> = rows
        .iter()
        .take(LLM_CONVERSATION_MAX_CALLS)
        .map(row_to_call)
        .collect();

    // Backfill prompt/answer content from GenAI log events when any Answer call lacks content.
    let lacking_indices: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.kind == LlmCallKind::Answer && !c.span_id.is_empty() && call_lacks_content(&c.content)
        })
        .map(|(i, _)| i)
        .collect();

    let log_events = if lacking_indices.is_empty() {
        LlmLogEventsRead::NotNeeded
    } else if let Some(ref l_scope) = log_scope {
        let readable_indices: Vec<usize> = lacking_indices
            .iter()
            .copied()
            .filter(|&idx| {
                let sid = &calls[idx].service_id;
                sid.is_empty() || l_scope.is_readable(sid)
            })
            .collect();
        let target_state = if readable_indices.len() < lacking_indices.len() {
            LlmLogEventsRead::NotAllowed
        } else {
            LlmLogEventsRead::Read
        };
        if readable_indices.is_empty() {
            target_state
        } else {
            let readable_log_calls: Vec<LlmLogEventCall> = readable_indices
                .iter()
                .map(|&idx| {
                    let c = &calls[idx];
                    LlmLogEventCall {
                        span_id: c.span_id.clone(),
                        trace_id: c.trace_id.clone(),
                        start_ms: c.start_ms,
                        end_ms: c.end_ms,
                        is_model_call: c.kind == LlmCallKind::Answer,
                    }
                })
                .collect();
            let windows = get_log_event_windows(&readable_log_calls, LLM_LOG_EVENT_MAX_WINDOWS);
            if windows.is_empty() {
                target_state
            } else {
                let span_ids: Vec<String> = readable_log_calls
                    .iter()
                    .map(|c| c.span_id.clone())
                    .filter(|s| !s.is_empty())
                    .collect();
                let log_filter = l_scope.to_service_filter(None, None);
                let stmt = build_log_events_statement(
                    state.client.database(),
                    &project_id,
                    &windows,
                    &log_filter,
                    &span_ids,
                );
                match state
                    .client
                    .query_statement_json_values(&stmt, &log_event_query_settings())
                    .await
                {
                    Ok(log_rows) => {
                        let records: Vec<LlmLogEventRecord> = log_rows
                            .iter()
                            .take(LLM_LOG_EVENT_MAX_RECORDS)
                            .map(row_to_log_record)
                            .collect();
                        let all_log_calls: Vec<LlmLogEventCall> = calls
                            .iter()
                            .map(|c| LlmLogEventCall {
                                span_id: c.span_id.clone(),
                                trace_id: c.trace_id.clone(),
                                start_ms: c.start_ms,
                                end_ms: c.end_ms,
                                is_model_call: c.kind == LlmCallKind::Answer,
                            })
                            .collect();
                        let assigned = assign_log_records_to_calls(&all_log_calls, &records);
                        for idx in readable_indices {
                            if let Some(recs) = assigned.get(&calls[idx].span_id) {
                                if !recs.is_empty() {
                                    let log_content = read_log_events_content(recs);
                                    let existing = std::mem::take(&mut calls[idx].content);
                                    calls[idx].content = merge_call_content(existing, log_content);
                                }
                            }
                        }
                        target_state
                    }
                    Err(err) => {
                        tracing::warn!("Could not read GenAI log events of a conversation: {err}");
                        LlmLogEventsRead::Failed
                    }
                }
            }
        }
    } else {
        LlmLogEventsRead::NotAllowed
    };

    let transcript = build_transcript(&calls);
    let conversation_id = match key.kind {
        LlmConversationKeyKind::Conversation => key.value.clone(),
        LlmConversationKeyKind::Request => String::new(),
    };
    let resp = LlmConversationDetailResponse {
        key: key.encode(),
        kind: key.kind,
        conversation_id,
        transcript,
        truncated,
        log_events,
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}

/// `POST /telemetry/llm/answer-stats`: returns answer counts and bad-answer
/// percentage for an AI / LLM monitor preview (`MonitorStepLlmMonitor`).
pub(crate) async fn llm_answer_stats(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);

    let requested_services = read_valid_uuid_service_ids(body, "telemetryServiceIds");
    let raw_issues = if body.get("issues").is_some_and(Value::is_array) {
        LlmAnswerIssue::from_values(body.get("issues"))
    } else {
        ALL_ISSUES.to_vec()
    };
    let slow_secs = body
        .get("slowAnswerSeconds")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.min(LLM_MONITOR_MAX_SLOW_ANSWER_SECONDS));
    let slow_answer_ms = slow_secs.map(|s| (s * 1000.0).round() as i64);

    let issues = if raw_issues.is_empty() && slow_answer_ms.is_none() {
        ALL_ISSUES.to_vec()
    } else {
        raw_issues
    };

    let model: Option<String> = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(LLM_MONITOR_MAX_MODEL_LENGTH).collect());

    let window_secs = body
        .get("lastXSecondsOfCalls")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| (n.round() as i64).clamp(1, LLM_MONITOR_MAX_WINDOW_SECONDS))
        .unwrap_or(LLM_MONITOR_DEFAULT_WINDOW_SECONDS);

    let end = Utc::now();
    let start = end - Duration::seconds(window_secs);

    let service_filter = span_scope.to_service_filter(requested_services.as_deref(), None);
    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: false,
        service_filter: &service_filter,
    };

    let stmt = build_answer_count_statement(&scope, &issues, slow_answer_ms, model.as_deref());
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let row = rows.first().and_then(Value::as_object).unwrap_or(&empty);
    let answer_count = json_i64(row, "answerCount").max(0);
    let bad_answer_count = json_i64(row, "badAnswerCount").clamp(0, answer_count);
    let bad_answer_percent = if answer_count > 0 {
        let pct = (bad_answer_count as f64 / answer_count as f64) * 100.0;
        (pct * 100.0).round() / 100.0
    } else {
        0.0
    };

    let resp = LlmAnswerStatsResponse {
        answer_count,
        bad_answer_count,
        bad_answer_percent,
        start_time: start.to_rfc3339_opts(SecondsFormat::Millis, true),
        end_time: end.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_query_handler_parsers_cover_all_variants() {
        let mut body = Map::new();
        assert!(read_issue_filter(&body).is_none());
        body.insert("issue".into(), json!("any"));
        assert!(matches!(
            read_issue_filter(&body),
            Some(LlmIssueFilter::Any)
        ));
        body.insert("issue".into(), json!("failed"));
        assert!(matches!(
            read_issue_filter(&body),
            Some(LlmIssueFilter::One(_))
        ));
        body.insert("issue".into(), json!("not-a-real-issue"));
        assert!(read_issue_filter(&body).is_none());

        assert_eq!(clamp_usize(Some(&json!(5)), 10, 1, 20), 5);
        assert_eq!(clamp_usize(Some(&json!(0)), 10, 1, 20), 1);
        assert_eq!(clamp_usize(Some(&json!(99)), 10, 1, 20), 20);
        assert_eq!(clamp_usize(Some(&json!(7.9)), 10, 1, 20), 7);
        assert_eq!(clamp_usize(Some(&json!(" 12 ")), 10, 1, 20), 12);
        assert_eq!(clamp_usize(Some(&json!("bad")), 10, 1, 20), 10);
        assert_eq!(clamp_usize(None, 10, 1, 20), 10);

        let fallback = Utc::now();
        assert_eq!(read_body_date(None, fallback), fallback);
        let parsed = read_body_date(Some(&json!("2026-05-01T00:00:00Z")), fallback);
        assert_ne!(parsed, fallback);

        let uid = "11111111-1111-1111-1111-111111111111";
        let svcs: Map<String, Value> = json!({
            "serviceIds": [uid, { "value": uid }, "not-a-uuid", "  "]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            read_service_ids(&svcs, "serviceIds"),
            Some(vec![uid.to_string(), "not-a-uuid".to_string()])
        );
        assert_eq!(
            read_valid_uuid_service_ids(&svcs, "serviceIds"),
            Some(vec![uid.to_string()])
        );
        assert!(read_valid_uuid_service_ids(&Map::new(), "serviceIds").is_none());

        // Row readers & partial JSON message extraction
        let row: Map<String, Value> = json!({
            "f_num": 1.5,
            "f_int": -2,
            "f_u": 4u64,
            "f_str": " 3.25 ",
            "f_blank": "  ",
            "i_u": 9u64,
            "i_s": " -11 ",
            "i_f": 7.8,
            "arr": ["a", "", "b"]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!((json_f64(&row, "f_num") - 1.5).abs() < 1e-9);
        assert!((json_f64(&row, "f_int") + 2.0).abs() < 1e-9);
        assert!((json_f64(&row, "f_u") - 4.0).abs() < 1e-9);
        assert!((json_f64(&row, "f_str") - 3.25).abs() < 1e-9);
        assert_eq!(json_opt_f64(None), None);
        assert_eq!(json_opt_f64(Some(&Value::Null)), None);
        assert_eq!(json_opt_f64(row.get("f_blank")), None);
        assert_eq!(json_opt_f64(row.get("f_str")), Some(3.25));
        assert_eq!(json_opt_f64(row.get("f_int")), Some(-2.0));
        assert_eq!(json_i64(&row, "i_u"), 9);
        assert_eq!(json_i64(&row, "i_s"), -11);
        assert_eq!(json_i64(&row, "i_f"), 7);
        assert_eq!(json_string_array(&row, "arr"), vec!["a", "b"]);
        assert!(!format_epoch_ms_iso(1_700_000_000_000).is_empty());

        let partial = r#"[{"role":"user","content":"Line1\nLine2\r\t\"quoted\"\\\/x"}]"#;
        let extracted = extract_partial_json_message_text(partial);
        assert_eq!(extracted.as_deref(), Some("Line1\nLine2\r\t\"quoted\"\\/x"));
        assert!(extract_partial_json_message_text(r#"{"role":"user","content":"   "}"#).is_none());
    }
}
