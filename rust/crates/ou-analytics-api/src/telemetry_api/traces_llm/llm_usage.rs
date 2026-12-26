//! `POST /telemetry/llm/metric-usage` and `POST /telemetry/llm/usage`
//! (`LlmMetricUsageReader.ts`, `LlmCountedCallsSql.ts`, `LlmUsageReader.ts`,
//! `LlmMetricUsage.ts`, `LlmUsage.ts`).

use super::*;
use crate::llm_conversations::{
    append_llm_person_sql, append_llm_team_sql, is_scrub_placeholder, LLM_USAGE_HIDDEN_GROUP_KEY,
};
use ou_telemetry::llm_calls::{llm_provider_name, llm_provider_stored_values};
use ou_telemetry::pipelines::LLM_CONVERSATION_ID_ATTRIBUTE_KEYS;
use std::collections::BTreeSet;

const LLM_USAGE_MAX_ROWS: usize = 20_000;
const GROUP_PREFIX: &str = "g:";
const LLM_CARRIER_WINDOW_BEFORE_MS: i64 = 10 * 60 * 1000;
const LLM_CARRIER_WINDOW_AFTER_MS: i64 = 6 * 60 * 60 * 1000;
/// How long before and after the calls the usage metrics of their sessions are looked for: a tool
/// sends the two apart.
const LLM_SESSION_METRICS_MARGIN_MS: i64 = 10 * 60 * 1000;

/// Multiplier converting micro-USD (`codex.turn.cost_microusd`) to USD (`LlmMetricConventions.ts`).
pub(super) const MICRO_USD_TO_USD: f64 = 0.000_001;

/// Token usage metric names (`LlmMetricConventions.ts:LlmTokenUsageMetricNames`).
/// Deliberately excludes `gemini_cli.token.usage` because Gemini CLI also emits
/// `gen_ai.client.token.usage` for the same tokens.
pub(super) const LLM_TOKEN_USAGE_METRIC_NAMES: &[&str] = &[
    "gen_ai.client.token.usage",
    "gen_ai.client.token.count",
    "llm.token.usage",
    "llm.usage.tokens",
    "claude_code.token.usage",
    "cursor.token.usage",
    "codex.turn.token_usage",
];

/// USD-denominated LLM cost metrics (`LlmMetricConventions.ts:LlmCostMetricNames`).
pub(super) const LLM_USD_COST_METRIC_NAMES: &[&str] = &[
    "gen_ai.client.cost",
    "gen_ai.client.cost.usd",
    "gen_ai.usage.cost",
    "litellm_spend_metric",
    "litellm.cost.total",
    "claude_code.cost.usage",
    "cursor.cost.usage",
];

/// Micro-USD-denominated LLM cost metrics (`LlmMetricConventions.ts:LlmMicroUsdCostMetricNames`).
pub(super) const LLM_MICRO_USD_COST_METRIC_NAMES: &[&str] = &["codex.turn.cost_microusd"];

const LLM_TOKEN_TYPE_ATTRIBUTE_KEYS: &[&str] = &[
    "gen_ai.token.type",
    "llm.token.type",
    "type",
    "cursor.token.type",
    "token_type",
];

const LLM_METRIC_USER_ATTRIBUTE_KEYS: &[&str] = &[
    "user.email",
    "cursor.user.email",
    "user.id",
    "user.account_uuid",
    "user.account_id",
    "cursor.user.id",
    "resource.user.email",
    "resource.cursor.user.email",
    "resource.user.id",
    "resource.user.account_uuid",
    "resource.user.account_id",
    "resource.cursor.user.id",
];

const LLM_METRIC_TEAM_ATTRIBUTE_KEYS: &[&str] = &[
    "team.id",
    "team",
    "cost_center",
    "department",
    "cursor.team.id",
    "resource.team.id",
    "resource.team",
    "resource.cost_center",
    "resource.department",
    "resource.cursor.team.id",
];

const LLM_METRIC_MODEL_ATTRIBUTE_KEYS: &[&str] = &[
    "gen_ai.request.model",
    "model",
    "cursor.model.name",
    "resource.gen_ai.request.model",
    "resource.model",
    "resource.cursor.model.name",
];

const LLM_METRIC_PROVIDER_ATTRIBUTE_KEYS: &[&str] = &[
    "gen_ai.provider.name",
    "gen_ai.system",
    "llm.system",
    "llm.provider",
];

const IS_CUMULATIVE_SQL: &str = "ifNull(aggregationTemporality, '') = 'Cumulative'";
const SERIES_POINTS_SQL: &str =
    "arraySort(groupArrayIf((timeUnixNano, coalesce(value, sum, 0)), ifNull(aggregationTemporality, '') = 'Cumulative')) AS seriesPoints";
const SERIES_STEPS_SQL: &str = "arraySum(arrayMap((current, previous) -> if(current >= previous, current - previous, greatest(current, 0)), \
     arrayPopFront(arrayMap(seriesPoint -> seriesPoint.2, seriesPoints)), \
     arrayPopBack(arrayMap(seriesPoint -> seriesPoint.2, seriesPoints))))";
const SERIES_IDENTITY_SQL: &str = "aggregationTemporality, \
     if(ifNull(aggregationTemporality, '') = 'Cumulative', cityHash64(mapKeys(attributes), mapValues(attributes)), 0), \
     if(ifNull(aggregationTemporality, '') = 'Cumulative', ifNull(startTimeUnixNano, 0), 0)";
const SYSTEM_SQL: &str = "attributes['gen_ai.system']";
const PROVIDER_NAME_SQL: &str = "attributes['gen_ai.provider.name']";

const LLM_CARRIES_TOKENS_SQL: &str =
    "(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0)";
const LLM_CARRIES_COST_SQL: &str = "llmCost > 0";
const LLM_CARRIES_ANY_SQL: &str =
    "((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0) OR llmCost > 0)";
const LLM_FIGURES_CARRIED_SQL: &str = "arrayFilter(carriedTag -> carriedTag != '', \
     [if((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0), 't', ''), \
      if(llmCost > 0, 'c', '')])";

/// All GenAI usage metric names read by `llm_metric_usage`, `llm_usage`, and `llm_setup_check`.
pub(super) fn all_llm_usage_metric_names() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for list in [
        LLM_USD_COST_METRIC_NAMES,
        LLM_MICRO_USD_COST_METRIC_NAMES,
        LLM_TOKEN_USAGE_METRIC_NAMES,
    ] {
        for &name in list {
            if !out.iter().any(|existing| existing == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LlmUsageDimension {
    None,
    Employee,
    Team,
    Model,
    Provider,
    Service,
}

impl LlmUsageDimension {
    fn from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "employee" => Self::Employee,
            "team" => Self::Team,
            "model" => Self::Model,
            "provider" => Self::Provider,
            "service" => Self::Service,
            _ => Self::None,
        }
    }

    fn metric_group_keys(self) -> &'static [&'static str] {
        match self {
            Self::Employee => LLM_METRIC_USER_ATTRIBUTE_KEYS,
            Self::Team => LLM_METRIC_TEAM_ATTRIBUTE_KEYS,
            Self::Model => LLM_METRIC_MODEL_ATTRIBUTE_KEYS,
            Self::Provider => LLM_METRIC_PROVIDER_ATTRIBUTE_KEYS,
            Self::Service | Self::None => &[],
        }
    }

    /// Whether the calls of a service are told apart further. A service is every row's own.
    fn groups_calls(self) -> bool {
        !matches!(self, Self::Service | Self::None)
    }

    /// What a call is grouped by. A person and a team are read as the conversations read them, so
    /// that what a scrub rule left of a name is never somebody's spend.
    fn append_call_group_sql(self, stmt: &mut Statement) {
        let column = match self {
            Self::Employee => return append_llm_person_sql(stmt),
            Self::Team => return append_llm_team_sql(stmt),
            Self::Model => "ifNull(llmRequestModel, '')",
            Self::Provider => "ifNull(llmSystem, '')",
            Self::Service | Self::None => "''",
        };
        stmt.push_sql(column);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenDirection {
    Input,
    Output,
}

fn token_direction(metric: &str, token_type: &str) -> Option<TokenDirection> {
    let tt = token_type.trim().to_ascii_lowercase();
    if tt.is_empty() {
        return None;
    }
    match tt.as_str() {
        "input" | "prompt" => Some(TokenDirection::Input),
        "output" | "completion" => Some(TokenDirection::Output),
        "cacheread" | "cachecreation" if metric.eq_ignore_ascii_case("claude_code.token.usage") => {
            Some(TokenDirection::Input)
        }
        _ => None,
    }
}

fn normalize_group_value(dim: LlmUsageDimension, raw: &str) -> String {
    let trimmed = raw.trim();
    if dim == LlmUsageDimension::Provider && !trimmed.is_empty() {
        return llm_provider_name(trimmed);
    }
    if matches!(dim, LlmUsageDimension::Employee | LlmUsageDimension::Team)
        && is_scrub_placeholder(trimmed)
    {
        return LLM_USAGE_HIDDEN_GROUP_KEY.to_string();
    }
    trimmed.to_string()
}

fn finite(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn opt_trimmed_str(body: &Map<String, Value>, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn append_first_attr_value(stmt: &mut Statement, keys: &[&str]) {
    if keys.is_empty() {
        stmt.push_sql("''");
        return;
    }
    stmt.push_sql("coalesce(");
    for (idx, &key) in keys.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_sql("nullIf(attributes[");
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql("], '')");
    }
    stmt.push_sql(", '')");
}

fn append_first_attr_key(stmt: &mut Statement, keys: &[&str]) {
    if keys.is_empty() {
        stmt.push_sql("''");
        return;
    }
    stmt.push_sql("multiIf(");
    for &key in keys {
        stmt.push_sql("attributes[");
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql("] != '', ");
        stmt.push_text_param(key, ParamOptions::plain());
        stmt.push_sql(", ");
    }
    stmt.push_sql("'')");
}

struct MetricUsageQuery<'a> {
    db: &'a str,
    project_id: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    dimension: LlmUsageDimension,
    service_filter: &'a TelemetryServiceFilter,
    service_id: Option<&'a str>,
    llm_system: Option<&'a str>,
    llm_model: Option<&'a str>,
    llm_user: Option<&'a str>,
    llm_team: Option<&'a str>,
}

fn build_metric_usage_statement(q: &MetricUsageQuery<'_>) -> Statement {
    let group_keys = q.dimension.metric_group_keys();
    let grouped = !group_keys.is_empty();

    let mut stmt = Statement::from_sql(
        "SELECT metric, serviceKey, groupKey, groupAttribute, tokenType, sum(seriesIncrease) AS value FROM (\
         SELECT name AS metric, toString(primaryEntityId) AS serviceKey, ",
    );
    if grouped {
        stmt.push_sql(&format!("concat('{GROUP_PREFIX}', "));
        append_first_attr_value(&mut stmt, group_keys);
        stmt.push_sql(") AS groupKey, ");
        append_first_attr_key(&mut stmt, group_keys);
        stmt.push_sql(" AS groupAttribute, ");
    } else {
        stmt.push_sql("'' AS groupKey, '' AS groupAttribute, ");
    }
    append_first_attr_value(&mut stmt, LLM_TOKEN_TYPE_ATTRIBUTE_KEYS);
    stmt.push_sql(" AS tokenType, ");
    stmt.push_sql(SERIES_POINTS_SQL);
    stmt.push_sql(&format!(
        ", if({IS_CUMULATIVE_SQL}, {SERIES_STEPS_SQL} + if(ifNull(min(startTime) >= "
    ));
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(q.start),
    );
    // Not when it starts at its first point: nobody knows since when it had counted until then.
    stmt.push_sql(
        " AND min(startTime) < min(time), 0), greatest(ifNull(seriesPoints[1].2, 0), 0), 0), sum(coalesce(value, sum, 0))) AS seriesIncrease FROM ",
    );
    stmt.push_identifier(q.db);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, q.project_id.to_string());
    stmt.push_sql(" AND name IN ");
    stmt.push_text_array_param(&all_llm_usage_metric_names(), ParamOptions::plain());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(q.start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(q.end));
    stmt.push_sql(" AND retentionDate >= now()");
    q.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");

    if let Some(sid) = q.service_id {
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, sid.to_string());
    }
    if let Some(sys) = q.llm_system {
        let spellings = llm_provider_stored_values(sys);
        if !spellings.is_empty() {
            stmt.push_sql(&format!(" AND ({SYSTEM_SQL} IN "));
            stmt.push_text_array_param(&spellings, ParamOptions::plain());
            stmt.push_sql(&format!(" OR {PROVIDER_NAME_SQL} IN "));
            stmt.push_text_array_param(&spellings, ParamOptions::plain());
            stmt.push_sql(")");
        }
    }
    for (keys, opt_val) in [
        (LLM_METRIC_MODEL_ATTRIBUTE_KEYS, q.llm_model),
        (LLM_METRIC_USER_ATTRIBUTE_KEYS, q.llm_user),
        (LLM_METRIC_TEAM_ATTRIBUTE_KEYS, q.llm_team),
    ] {
        if let Some(val) = opt_val {
            stmt.push_sql(" AND ");
            append_first_attr_value(&mut stmt, keys);
            stmt.push_sql(" = ");
            stmt.push_text_param(val, ParamOptions::plain());
        }
    }

    stmt.push_sql(&format!(
        " GROUP BY metric, serviceKey, groupKey, groupAttribute, tokenType, {SERIES_IDENTITY_SQL}"
    ));
    if grouped {
        stmt.push_sql(
            ") GROUP BY GROUPING SETS ((metric, serviceKey, tokenType), \
             (metric, serviceKey, groupKey, groupAttribute, tokenType))",
        );
    } else {
        stmt.push_sql(") GROUP BY metric, serviceKey, groupKey, groupAttribute, tokenType");
    }
    stmt.push_sql(&format!(
        " ORDER BY groupKey = '' DESC, value DESC LIMIT {}",
        LLM_USAGE_MAX_ROWS + 1
    ));
    stmt
}

#[derive(Debug, Clone)]
struct MetricRow {
    metric: String,
    service: String,
    group: String,
    is_total: bool,
    token_type: String,
    value: f64,
}

fn parse_metric_rows(rows: &[Value]) -> (Vec<MetricRow>, bool) {
    let truncated = rows.len() > LLM_USAGE_MAX_ROWS;
    let parsed = rows
        .iter()
        .take(LLM_USAGE_MAX_ROWS)
        .filter_map(Value::as_object)
        .map(|o| {
            let group_key = o.get("groupKey").and_then(Value::as_str).unwrap_or("");
            let is_total = !group_key.starts_with(GROUP_PREFIX);
            MetricRow {
                metric: o
                    .get("metric")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                service: o
                    .get("serviceKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                group: if is_total {
                    String::new()
                } else {
                    group_key[GROUP_PREFIX.len()..].to_string()
                },
                is_total,
                token_type: o
                    .get("tokenType")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                value: finite(json_to_f64(o.get("value"))),
            }
        })
        .collect();
    (parsed, truncated)
}

#[derive(Debug, Default, Clone)]
struct MetricFigures {
    input_tokens: f64,
    output_tokens: f64,
    cost_usd: f64,
    has_cost: bool,
    has_tokens: bool,
}

impl MetricFigures {
    fn add_row(&mut self, row: &MetricRow) {
        let name = row.metric.trim().to_ascii_lowercase();
        let val = finite(row.value);
        if LLM_USD_COST_METRIC_NAMES.contains(&name.as_str()) {
            self.cost_usd += val;
            self.has_cost = true;
            return;
        }
        if LLM_MICRO_USD_COST_METRIC_NAMES.contains(&name.as_str()) {
            self.cost_usd += val * MICRO_USD_TO_USD;
            self.has_cost = true;
            return;
        }
        if LLM_TOKEN_USAGE_METRIC_NAMES.contains(&name.as_str()) {
            match token_direction(&name, &row.token_type) {
                Some(TokenDirection::Input) => {
                    self.input_tokens += val;
                    self.has_tokens = true;
                }
                Some(TokenDirection::Output) => {
                    self.output_tokens += val;
                    self.has_tokens = true;
                }
                None => {}
            }
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "inputTokens": self.input_tokens.max(0.0).round() as u64,
            "outputTokens": self.output_tokens.max(0.0).round() as u64,
            "costUsd": self.cost_usd,
            "hasCost": self.has_cost,
            "hasTokens": self.has_tokens,
        })
    }
}

fn fold_metric_rows(rows: &[MetricRow], dim: LlmUsageDimension, truncated: bool) -> Value {
    let mut totals = MetricFigures::default();
    let mut groups: HashMap<String, MetricFigures> = HashMap::new();
    let by_service = dim == LlmUsageDimension::Service;
    let grouped = dim != LlmUsageDimension::None;

    for row in rows {
        if row.is_total {
            totals.add_row(row);
        }
        if !grouped || (by_service && !row.is_total) || (!by_service && row.is_total) {
            continue;
        }
        let key = if by_service {
            row.service.trim().to_string()
        } else {
            normalize_group_value(dim, &row.group)
        };
        let entry = groups.entry(key).or_default();
        entry.add_row(row);
    }

    let mut group_list: Vec<(String, MetricFigures)> = groups
        .into_iter()
        .filter(|(_, fig)| fig.has_cost || fig.has_tokens)
        .collect();
    group_list.sort_by(|(ka, a), (kb, b)| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| {
                (b.input_tokens + b.output_tokens).total_cmp(&(a.input_tokens + a.output_tokens))
            })
            .then_with(|| ka.cmp(kb))
    });

    let groups_json: Vec<Value> = group_list
        .into_iter()
        .map(|(key, fig)| {
            json!({
                "key": key,
                "inputTokens": fig.input_tokens.max(0.0).round() as u64,
                "outputTokens": fig.output_tokens.max(0.0).round() as u64,
                "costUsd": fig.cost_usd,
                "hasCost": fig.has_cost,
                "hasTokens": fig.has_tokens,
            })
        })
        .collect();

    json!({
        "totals": totals.to_json(),
        "groups": groups_json,
        "truncated": truncated,
    })
}

pub(in crate::telemetry_api) async fn llm_metric_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&st, &h, b, SIG_METRIC, 7 * 24).await?;
    let dim = LlmUsageDimension::from_str(
        req.body
            .get("dimension")
            .and_then(Value::as_str)
            .unwrap_or("none"),
    );
    if req.service_filter.denies_all() {
        return Ok((StatusCode::OK, Json(fold_metric_rows(&[], dim, false))).into_response());
    }
    let service_id = opt_trimmed_str(&req.body, "serviceId");
    let llm_system = opt_trimmed_str(&req.body, "llmSystem");
    let llm_model = opt_trimmed_str(&req.body, "llmModel");
    let llm_user = opt_trimmed_str(&req.body, "llmUser");
    let llm_team = opt_trimmed_str(&req.body, "llmTeam");

    let stmt = build_metric_usage_statement(&MetricUsageQuery {
        db: st.client.database(),
        project_id: &req.project_id,
        start: req.start,
        end: req.end,
        dimension: dim,
        service_filter: &req.service_filter,
        service_id: service_id.as_deref(),
        llm_system: llm_system.as_deref(),
        llm_model: llm_model.as_deref(),
        llm_user: llm_user.as_deref(),
        llm_team: llm_team.as_deref(),
    });
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let rows = st.client.query_statement_json_values(&stmt, &qs).await?;
    let (parsed, truncated) = parse_metric_rows(&rows);
    Ok((
        StatusCode::OK,
        Json(fold_metric_rows(&parsed, dim, truncated)),
    )
        .into_response())
}

// ============================================================================
// Combined LLM Usage (`LlmCountedCallsSql` + `LlmUsageReader` + `LlmUsageUtil.fold`)
// ============================================================================

struct SpanUsageQuery<'a> {
    db: &'a str,
    project_id: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    dimension: LlmUsageDimension,
    service_filter: &'a TelemetryServiceFilter,
    service_id: Option<&'a str>,
    llm_system: Option<&'a str>,
    llm_model: Option<&'a str>,
    /// The metrics the caller may read; `None` when it may read none.
    metric_filter: Option<&'a TelemetryServiceFilter>,
}

fn append_carrier_where(stmt: &mut Statement, q: &SpanUsageQuery<'_>) {
    let win_start = q.start - ChronoDuration::milliseconds(LLM_CARRIER_WINDOW_BEFORE_MS);
    let win_end = q.end + ChronoDuration::milliseconds(LLM_CARRIER_WINDOW_AFTER_MS);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, q.project_id.to_string());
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
    q.service_filter
        .append_to_statement(stmt, "primaryEntityId");
    stmt.push_sql(&format!(" AND {LLM_CARRIES_ANY_SQL}"));
}

fn append_covered_condition(stmt: &mut Statement, q: &SpanUsageQuery<'_>, tag: &str) {
    stmt.push_sql(&format!(
        "(cityHash64(traceId, spanId, '{tag}') IN \
         (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin({LLM_FIGURES_CARRIED_SQL})) FROM "
    ));
    stmt.push_identifier(q.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, q);
    stmt.push_sql(&format!(
        " AND ifNull(parentSpanId, '') != '' AND ifNull(parentSpanId, '') != spanId) \
         OR (llmCallKind = 'agent' AND cityHash64(traceId, spanId, '{tag}') IN \
         (SELECT cityHash64(runTraceId, runSpanId, runFigure) FROM \
         (SELECT cityHash64(traceId) AS innerTraceHash, startTimeUnixNano AS innerStart, \
          arrayJoin({LLM_FIGURES_CARRIED_SQL}) AS innerFigure FROM "
    ));
    stmt.push_identifier(q.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, q);
    stmt.push_sql(
        " AND llmCallKind != 'agent' AND cityHash64(traceId) IN (SELECT cityHash64(traceId) FROM ",
    );
    stmt.push_identifier(q.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, q);
    stmt.push_sql(&format!(
        " AND llmCallKind = 'agent')) AS innerCall INNER JOIN \
         (SELECT cityHash64(traceId) AS runTraceHash, traceId AS runTraceId, spanId AS runSpanId, \
          startTimeUnixNano AS runStart, endTimeUnixNano AS runEnd, \
          arrayJoin({LLM_FIGURES_CARRIED_SQL}) AS runFigure FROM "
    ));
    stmt.push_identifier(q.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, q);
    stmt.push_sql(
        " AND llmCallKind = 'agent') AS agentRun \
         ON innerCall.innerTraceHash = agentRun.runTraceHash AND innerCall.innerFigure = agentRun.runFigure \
         WHERE innerCall.innerStart >= agentRun.runStart AND innerCall.innerStart <= agentRun.runEnd)))",
    );
}

/// Whose each session is, as its usage metrics name them.
fn append_people_of_sessions(
    stmt: &mut Statement,
    q: &SpanUsageQuery<'_>,
    metric_filter: &TelemetryServiceFilter,
) {
    let margin = ChronoDuration::milliseconds(LLM_SESSION_METRICS_MARGIN_MS);
    stmt.push_sql(
        "SELECT personSession, argMax(namedPerson, namedAt) AS sessionPerson FROM (SELECT ",
    );
    append_first_attr_value(stmt, &LLM_CONVERSATION_ID_ATTRIBUTE_KEYS);
    stmt.push_sql(" AS personSession, ");
    append_first_attr_value(stmt, LLM_METRIC_USER_ATTRIBUTE_KEYS);
    stmt.push_sql(" AS namedPerson, time AS namedAt FROM ");
    stmt.push_identifier(q.db);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, q.project_id.to_string());
    stmt.push_sql(" AND name IN ");
    stmt.push_text_array_param(&all_llm_usage_metric_names(), ParamOptions::plain());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(q.start - margin),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(q.end + margin),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    metric_filter.append_to_statement(stmt, "primaryEntityId");
    stmt.push_sql(") WHERE personSession != '' AND namedPerson != '' GROUP BY personSession");
}

fn build_span_usage_statement(q: &SpanUsageQuery<'_>) -> Statement {
    let grouped = q.dimension.groups_calls();
    // Gemini CLI names the person on its metrics and not on its calls, and the session on both.
    let naming_metrics = q
        .metric_filter
        .filter(|_| q.dimension == LlmUsageDimension::Employee);
    let mut stmt = Statement::from_sql(
        "SELECT serviceKey, groupKey, \
         count() AS calls, countIf(statusCode = 2) AS erroredCalls, \
         sum(if(tokensCovered, 0, llmInputTokens)) AS inputTokens, \
         sum(if(tokensCovered, 0, llmOutputTokens)) AS outputTokens, \
         sum(if(tokensCovered, 0, llmTotalTokens)) AS totalTokens, \
         sum(if(costCovered, 0, llmCost)) AS costUsd \
         FROM (SELECT *, ",
    );
    stmt.push_sql(&match (grouped, naming_metrics) {
        (false, _) => "''".to_string(),
        (true, None) => format!("concat('{GROUP_PREFIX}', callGroup)"),
        (true, Some(_)) => {
            format!("concat('{GROUP_PREFIX}', if(callGroup != '', callGroup, sessionPerson))")
        }
    });
    stmt.push_sql(" AS groupKey FROM (SELECT toString(primaryEntityId) AS serviceKey, ");
    q.dimension.append_call_group_sql(&mut stmt);
    stmt.push_sql(&format!(
        " AS callGroup, llmConversationId, \
         statusCode, llmInputTokens, llmOutputTokens, llmTotalTokens, llmCost, \
         if({LLM_CARRIES_TOKENS_SQL}, "
    ));
    append_covered_condition(&mut stmt, q, "t");
    stmt.push_sql(&format!(
        ", 0) AS tokensCovered, if({LLM_CARRIES_COST_SQL}, "
    ));
    append_covered_condition(&mut stmt, q, "c");
    stmt.push_sql(", 0) AS costCovered FROM ");
    stmt.push_identifier(q.db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, q.project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(q.start),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(q.end));
    stmt.push_sql(" AND retentionDate >= now()");
    q.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");

    if let Some(sid) = q.service_id {
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, sid.to_string());
    }
    if let Some(sys) = q.llm_system {
        let spellings = llm_provider_stored_values(sys);
        if !spellings.is_empty() {
            stmt.push_sql(" AND llmSystem IN ");
            stmt.push_text_array_param(&spellings, ParamOptions::plain());
        }
    }
    if let Some(model) = q.llm_model {
        stmt.push_sql(" AND llmRequestModel = ");
        stmt.push_text_param(model, ParamOptions::plain());
    }
    stmt.push_sql(") AS usageOfCalls");
    if let Some(metric_filter) = naming_metrics {
        stmt.push_sql(" ANY LEFT JOIN (");
        append_people_of_sessions(&mut stmt, q, metric_filter);
        stmt.push_sql(") AS peopleOfSessions ON llmConversationId = personSession");
    }

    if grouped {
        stmt.push_sql(") GROUP BY GROUPING SETS ((serviceKey), (serviceKey, groupKey))");
    } else {
        stmt.push_sql(") GROUP BY serviceKey, groupKey");
    }
    stmt.push_sql(&format!(
        " ORDER BY groupKey = '' DESC, costUsd DESC, serviceKey ASC, groupKey ASC LIMIT {}",
        LLM_USAGE_MAX_ROWS + 1
    ));
    stmt
}

#[derive(Debug, Default, Clone)]
struct SpanUsageRow {
    service: String,
    is_total: bool,
    group: String,
    calls: f64,
    errored_calls: f64,
    input_tokens: f64,
    output_tokens: f64,
    total_tokens: f64,
    cost_usd: f64,
}

fn parse_span_usage_rows(rows: &[Value]) -> (Vec<SpanUsageRow>, bool) {
    let truncated = rows.len() > LLM_USAGE_MAX_ROWS;
    let parsed = rows
        .iter()
        .take(LLM_USAGE_MAX_ROWS)
        .filter_map(Value::as_object)
        .map(|o| {
            let group_key = o.get("groupKey").and_then(Value::as_str).unwrap_or("");
            let is_total = !group_key.starts_with(GROUP_PREFIX);
            SpanUsageRow {
                service: o
                    .get("serviceKey")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                is_total,
                group: if is_total {
                    String::new()
                } else {
                    group_key[GROUP_PREFIX.len()..].to_string()
                },
                calls: finite(json_to_f64(o.get("calls"))),
                errored_calls: finite(json_to_f64(o.get("erroredCalls"))),
                input_tokens: finite(json_to_f64(o.get("inputTokens"))),
                output_tokens: finite(json_to_f64(o.get("outputTokens"))),
                total_tokens: finite(json_to_f64(o.get("totalTokens"))),
                cost_usd: finite(json_to_f64(o.get("costUsd"))),
            }
        })
        .collect();
    (parsed, truncated)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageSignal {
    None,
    Calls,
    Metrics,
}

#[derive(Debug, Clone, Copy)]
struct ServiceSignals {
    tokens: UsageSignal,
    cost: UsageSignal,
}

#[derive(Debug, Default, Clone)]
struct UsageAccumulator {
    calls: f64,
    errored_calls: f64,
    input_tokens: f64,
    output_tokens: f64,
    total_tokens: f64,
    cost_usd: f64,
    tokens_from_calls: bool,
    tokens_from_metrics: bool,
    cost_from_calls: bool,
    cost_from_metrics: bool,
}

impl UsageAccumulator {
    fn add_span(&mut self, row: &SpanUsageRow, sig: ServiceSignals) {
        self.calls += row.calls.max(0.0);
        self.errored_calls += row.errored_calls.max(0.0);
        if sig.tokens == UsageSignal::Calls {
            let inp = row.input_tokens.max(0.0);
            let out = row.output_tokens.max(0.0);
            let tot = if row.total_tokens > 0.0 {
                row.total_tokens
            } else {
                inp + out
            };
            self.input_tokens += inp;
            self.output_tokens += out;
            self.total_tokens += tot.max(0.0);
            if inp + out + row.total_tokens > 0.0 {
                self.tokens_from_calls = true;
            }
        }
        if sig.cost == UsageSignal::Calls {
            let cost = row.cost_usd.max(0.0);
            self.cost_usd += cost;
            if cost > 0.0 {
                self.cost_from_calls = true;
            }
        }
    }

    fn add_metrics(&mut self, fig: &MetricFigures, sig: ServiceSignals) {
        if sig.tokens == UsageSignal::Metrics && fig.has_tokens {
            let inp = fig.input_tokens.max(0.0);
            let out = fig.output_tokens.max(0.0);
            self.input_tokens += inp;
            self.output_tokens += out;
            self.total_tokens += inp + out;
            if inp + out > 0.0 {
                self.tokens_from_metrics = true;
            }
        }
        if sig.cost == UsageSignal::Metrics && fig.has_cost {
            let cost = fig.cost_usd.max(0.0);
            self.cost_usd += cost;
            if cost > 0.0 {
                self.cost_from_metrics = true;
            }
        }
    }

    fn has_usage(&self) -> bool {
        self.calls > 0.0
            || (self.input_tokens + self.output_tokens + self.total_tokens) > 0.0
            || self.cost_usd > 0.0
    }

    fn source_str(from_calls: bool, from_metrics: bool) -> &'static str {
        match (from_calls, from_metrics) {
            (true, true) => "both",
            (true, false) => "calls",
            (false, true) => "metrics",
            (false, false) => "none",
        }
    }

    fn to_json_fields(&self, map: &mut Map<String, Value>) {
        map.insert("calls".into(), json!(self.calls.round() as u64));
        map.insert(
            "erroredCalls".into(),
            json!(self.errored_calls.round() as u64),
        );
        map.insert(
            "inputTokens".into(),
            json!(self.input_tokens.round() as u64),
        );
        map.insert(
            "outputTokens".into(),
            json!(self.output_tokens.round() as u64),
        );
        map.insert(
            "totalTokens".into(),
            json!(self.total_tokens.round() as u64),
        );
        map.insert("costUsd".into(), json!(self.cost_usd));
        map.insert(
            "tokenSource".into(),
            json!(Self::source_str(
                self.tokens_from_calls,
                self.tokens_from_metrics
            )),
        );
        map.insert(
            "costSource".into(),
            json!(Self::source_str(
                self.cost_from_calls,
                self.cost_from_metrics
            )),
        );
    }

    fn cmp_desc(&self, other: &Self, name_a: &str, name_b: &str) -> std::cmp::Ordering {
        other
            .cost_usd
            .total_cmp(&self.cost_usd)
            .then_with(|| {
                (other.input_tokens + other.output_tokens)
                    .total_cmp(&(self.input_tokens + self.output_tokens))
            })
            .then_with(|| other.calls.total_cmp(&self.calls))
            .then_with(|| name_a.cmp(name_b))
    }
}

/// Folds span usage rows + metric usage rows per service (`LlmUsageUtil.fold`),
/// choosing per service calls when calls report the figure else metrics.
fn fold_combined_usage(
    span_rows: &[SpanUsageRow],
    metric_rows: &[MetricRow],
    dim: LlmUsageDimension,
    metrics_left_out: bool,
    truncated: bool,
) -> Value {
    let mut calls_by_svc: HashMap<String, SpanUsageRow> = HashMap::new();
    for row in span_rows.iter().filter(|r| r.is_total) {
        let svc = row.service.trim().to_string();
        let entry = calls_by_svc
            .entry(svc.clone())
            .or_insert_with(|| SpanUsageRow {
                service: svc,
                is_total: true,
                ..Default::default()
            });
        entry.calls += row.calls;
        entry.errored_calls += row.errored_calls;
        entry.input_tokens += row.input_tokens;
        entry.output_tokens += row.output_tokens;
        entry.total_tokens += row.total_tokens;
        entry.cost_usd += row.cost_usd;
    }

    let mut metrics_by_svc: HashMap<String, MetricFigures> = HashMap::new();
    for row in metric_rows.iter().filter(|r| r.is_total) {
        let svc = row.service.trim().to_string();
        metrics_by_svc.entry(svc).or_default().add_row(row);
    }

    let mut all_services: BTreeSet<String> = BTreeSet::new();
    all_services.extend(calls_by_svc.keys().cloned());
    all_services.extend(metrics_by_svc.keys().cloned());

    let mut signals_by_svc: HashMap<String, ServiceSignals> = HashMap::new();
    let mut totals = UsageAccumulator::default();
    let mut service_accs: Vec<(String, UsageAccumulator)> = Vec::new();

    for svc_id in all_services {
        let calls = calls_by_svc.get(&svc_id);
        let metrics = metrics_by_svc.get(&svc_id);
        let call_tokens = calls.map_or(0.0, |c| c.input_tokens + c.output_tokens + c.total_tokens);
        let metric_tokens = metrics.map_or(0.0, |m| m.input_tokens + m.output_tokens);
        let sig = ServiceSignals {
            tokens: if call_tokens > 0.0 {
                UsageSignal::Calls
            } else if metrics.is_some_and(|m| m.has_tokens) && metric_tokens > 0.0 {
                UsageSignal::Metrics
            } else {
                UsageSignal::None
            },
            cost: if calls.is_some_and(|c| c.cost_usd > 0.0) {
                UsageSignal::Calls
            } else if metrics.is_some_and(|m| m.has_cost && m.cost_usd > 0.0) {
                UsageSignal::Metrics
            } else {
                UsageSignal::None
            },
        };
        signals_by_svc.insert(svc_id.clone(), sig);

        let mut svc_acc = UsageAccumulator::default();
        if let Some(c) = calls {
            svc_acc.add_span(c, sig);
            totals.add_span(c, sig);
        }
        if let Some(m) = metrics {
            svc_acc.add_metrics(m, sig);
            totals.add_metrics(m, sig);
        }
        if svc_acc.has_usage() {
            service_accs.push((svc_id, svc_acc));
        }
    }
    service_accs.sort_by(|(sa, a), (sb, b)| a.cmp_desc(b, sa, sb));

    let mut group_accs: HashMap<String, UsageAccumulator> = HashMap::new();
    if dim == LlmUsageDimension::Service {
        for (svc_id, acc) in &service_accs {
            group_accs.insert(svc_id.clone(), acc.clone());
        }
    } else if dim != LlmUsageDimension::None {
        for row in span_rows.iter().filter(|r| !r.is_total) {
            let svc = row.service.trim();
            if let Some(&sig) = signals_by_svc.get(svc) {
                let key = normalize_group_value(dim, &row.group);
                group_accs.entry(key).or_default().add_span(row, sig);
            }
        }
        // Fold metric group rows per (service, group) first so each service's signal applies once.
        let mut per_svc_group: HashMap<(String, String), MetricFigures> = HashMap::new();
        for row in metric_rows.iter().filter(|r| !r.is_total) {
            let svc = row.service.trim().to_string();
            let key = normalize_group_value(dim, &row.group);
            per_svc_group.entry((svc, key)).or_default().add_row(row);
        }
        for ((svc, key), fig) in per_svc_group {
            if let Some(&sig) = signals_by_svc.get(svc.as_str()) {
                group_accs.entry(key).or_default().add_metrics(&fig, sig);
            }
        }
    }

    let mut group_list: Vec<(String, UsageAccumulator)> = group_accs
        .into_iter()
        .filter(|(_, acc)| acc.has_usage())
        .collect();
    group_list.sort_by(|(ka, a), (kb, b)| a.cmp_desc(b, ka, kb));

    let mut totals_map = Map::new();
    totals.to_json_fields(&mut totals_map);

    let groups_json: Vec<Value> = group_list
        .into_iter()
        .map(|(key, acc)| {
            let mut m = Map::new();
            m.insert("key".into(), json!(key));
            acc.to_json_fields(&mut m);
            Value::Object(m)
        })
        .collect();

    let services_json: Vec<Value> = service_accs
        .into_iter()
        .map(|(svc_id, acc)| {
            let mut m = Map::new();
            m.insert("serviceId".into(), json!(svc_id));
            acc.to_json_fields(&mut m);
            Value::Object(m)
        })
        .collect();

    json!({
        "totals": Value::Object(totals_map),
        "groups": groups_json,
        "services": services_json,
        "metricsLeftOut": metrics_left_out,
        "truncated": truncated,
    })
}

pub(in crate::telemetry_api) async fn llm_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&st, &h, b.clone(), SIG_TRACE, 7 * 24).await?;
    let dim = LlmUsageDimension::from_str(
        req.body
            .get("dimension")
            .and_then(Value::as_str)
            .unwrap_or("none"),
    );

    let requested = extract_opt_string_vec(&req.body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&req.body, "telemetryServiceIds"));
    let excluded = extract_opt_string_vec(&req.body, "excludedServiceIds");
    let metric_filter = optional_secondary_signal_filter(
        &h,
        &b,
        SIG_METRIC,
        requested.as_deref(),
        excluded.as_deref(),
    )
    .await?;
    let metrics_left_out = metric_filter.is_none();

    if req.service_filter.denies_all() && metric_filter.is_none() {
        return Ok((
            StatusCode::OK,
            Json(fold_combined_usage(&[], &[], dim, true, false)),
        )
            .into_response());
    }

    let service_id = opt_trimmed_str(&req.body, "serviceId");
    let llm_system = opt_trimmed_str(&req.body, "llmSystem");
    let llm_model = opt_trimmed_str(&req.body, "llmModel");
    let db = st.client.database();
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);

    let span_fut = async {
        if req.service_filter.denies_all() {
            return Ok(Vec::new());
        }
        let stmt = build_span_usage_statement(&SpanUsageQuery {
            db,
            project_id: &req.project_id,
            start: req.start,
            end: req.end,
            dimension: dim,
            service_filter: &req.service_filter,
            service_id: service_id.as_deref(),
            llm_system: llm_system.as_deref(),
            llm_model: llm_model.as_deref(),
            metric_filter: metric_filter.as_ref(),
        });
        st.client.query_statement_json_values(&stmt, &qs).await
    };

    let metric_fut = async {
        let Some(ref mf) = metric_filter else {
            return Ok(Vec::new());
        };
        let stmt = build_metric_usage_statement(&MetricUsageQuery {
            db,
            project_id: &req.project_id,
            start: req.start,
            end: req.end,
            dimension: dim,
            service_filter: mf,
            service_id: service_id.as_deref(),
            llm_system: llm_system.as_deref(),
            llm_model: llm_model.as_deref(),
            llm_user: None,
            llm_team: None,
        });
        st.client.query_statement_json_values(&stmt, &qs).await
    };

    let (span_raw, metric_raw) = tokio::try_join!(span_fut, metric_fut)?;
    let (span_rows, span_trunc) = parse_span_usage_rows(&span_raw);
    let (metric_rows, metric_trunc) = parse_metric_rows(&metric_raw);

    let response = fold_combined_usage(
        &span_rows,
        &metric_rows,
        dim,
        metrics_left_out,
        span_trunc || metric_trunc,
    );
    Ok((StatusCode::OK, Json(response)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_metric_folding_handles_micro_usd_claude_cache_and_provider_normalization() {
        let rows = vec![
            MetricRow {
                metric: "codex.turn.cost_microusd".into(),
                service: "svc-codex".into(),
                group: String::new(),
                is_total: true,
                token_type: String::new(),
                value: 500_000.0,
            },
            MetricRow {
                metric: "claude_code.token.usage".into(),
                service: "svc-claude".into(),
                group: String::new(),
                is_total: true,
                token_type: "cacheRead".into(),
                value: 1_200.0,
            },
            MetricRow {
                metric: "claude_code.token.usage".into(),
                service: "svc-claude".into(),
                group: String::new(),
                is_total: true,
                token_type: "output".into(),
                value: 300.0,
            },
            MetricRow {
                metric: "codex.turn.token_usage".into(),
                service: "svc-codex".into(),
                group: String::new(),
                is_total: true,
                token_type: "total".into(),
                value: 9_999.0,
            },
        ];
        let folded = fold_metric_rows(&rows, LlmUsageDimension::None, false);
        assert!((folded["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-9);
        assert_eq!(folded["totals"]["inputTokens"], json!(1200));
        assert_eq!(folded["totals"]["outputTokens"], json!(300));
        let provider = |sent| normalize_group_value(LlmUsageDimension::Provider, sent);
        assert_eq!(provider("az.ai.openai"), "azure.ai.openai");
    }

    #[test]
    fn whoever_a_scrub_rule_hid_is_one_group_of_the_metrics() {
        let cost_of = |person: &str| MetricRow {
            metric: "claude_code.cost.usage".into(),
            service: "svc-claude".into(),
            group: person.into(),
            is_total: false,
            token_type: String::new(),
            value: 1.0,
        };
        let rows = [
            "[REDACTED]",
            "a***@acme.io",
            "[HASHED:0123456789abcdef]",
            "auth0|[HASHED:deadbeef]",
            "ann@acme.io",
            "[HASHED:tag]",
        ]
        .map(cost_of);
        let folded = fold_metric_rows(&rows, LlmUsageDimension::Employee, false);
        let groups: Vec<(&str, f64)> = folded["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|group| {
                let cost = group["costUsd"].as_f64().unwrap_or_default();
                (group["key"].as_str().unwrap_or("no key"), cost)
            })
            .collect();
        let hidden = ("[REDACTED]", 4.0);
        assert_eq!(
            groups,
            [hidden, ("[HASHED:tag]", 1.0), ("ann@acme.io", 1.0)]
        );
    }

    #[test]
    fn llm_combined_fold_merges_span_app_and_metric_coding_tool_without_double_counting() {
        let spans = vec![SpanUsageRow {
            service: "svc-app".into(),
            is_total: true,
            group: String::new(),
            calls: 5.0,
            errored_calls: 1.0,
            input_tokens: 1000.0,
            output_tokens: 250.0,
            total_tokens: 1250.0,
            cost_usd: 0.25,
        }];
        let metrics = vec![
            // Duplicate metric emitted by svc-app (MUST NOT double count!)
            MetricRow {
                metric: "gen_ai.client.cost".into(),
                service: "svc-app".into(),
                group: String::new(),
                is_total: true,
                token_type: String::new(),
                value: 0.25,
            },
            // Metric-only coding assistant (MUST be included!)
            MetricRow {
                metric: "claude_code.cost.usage".into(),
                service: "svc-claude".into(),
                group: String::new(),
                is_total: true,
                token_type: String::new(),
                value: 1.50,
            },
            MetricRow {
                metric: "claude_code.token.usage".into(),
                service: "svc-claude".into(),
                group: String::new(),
                is_total: true,
                token_type: "input".into(),
                value: 400.0,
            },
        ];
        let res = fold_combined_usage(&spans, &metrics, LlmUsageDimension::Service, false, false);
        assert!((res["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 1.75).abs() < 1e-9);
        assert_eq!(res["totals"]["inputTokens"], json!(1400));
        assert_eq!(res["totals"]["tokenSource"], json!("both"));
        assert_eq!(res["totals"]["costSource"], json!("both"));
        assert_eq!(res["services"].as_array().map(Vec::len), Some(2));
    }
}
