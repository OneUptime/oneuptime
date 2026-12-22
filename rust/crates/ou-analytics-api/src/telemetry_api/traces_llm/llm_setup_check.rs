//! `POST /telemetry/llm/setup-check` (`LlmSetupCheckReader.ts` & `LlmSetupCheckApi.ts`).

use super::llm_usage::{all_llm_usage_metric_names, normalize_llm_provider};
use super::*;
use crate::audit_log_access::interaction_props_for_caller;
use crate::llm_conversations::read_call_content;
use ou_db_pg::{DatabaseRequestType, RbacEngine};
use ou_schema_ir::find_pg_table;
use sqlx::Row;

const LLM_SETUP_CHECK_RECENT_DAYS: i64 = 7;
const LLM_SETUP_CHECK_UNINSTRUMENTED_HOURS: i64 = 24;
const LLM_SETUP_CHECK_PROVIDER_USAGE_DAYS: i64 = 90;
const LLM_SETUP_CHECK_MAX_LIST: usize = 10;
const LLM_SETUP_CHECK_CONTENT_LOG_SAMPLE: usize = 50;
const LLM_MESSAGE_MAX_JSON_LENGTH: usize = 256 * 1024;
const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;

const IS_ANSWER_SQL: &str =
    "(llmCallKind = 'answer' OR (llmCallKind = '' AND ifNull(llmRequestModel, '') != ''))";

const COMPANY_TOOL_PROVIDERS: &[&str] = &["claude-enterprise", "microsoft-365-copilot"];

const LLM_PROVIDER_USAGE_METRIC_NAMES: &[&str] = &[
    "oneuptime.llm.provider.cost",
    "oneuptime.llm.provider.tokens",
    "oneuptime.llm.provider.requests",
];
const LLM_CONNECTION_ID_ATTRIBUTE: &str = "oneuptime.llm.connection.id";

/// Exact Node `LLM_METRIC_SOURCE_PREFIXES` (`LlmSetupCheckApi.ts:115-124`).
/// Notably uses `copilot_chat.` (NOT `copilot.`).
const LLM_METRIC_SOURCE_PREFIXES: &[(&str, &str)] = &[
    ("claude_code.", "claude-code"),
    ("codex.", "codex"),
    ("gemini_cli.", "gemini-cli"),
    ("cursor.", "cursor"),
    ("copilot_chat.", "copilot"),
];

const LLM_CONTENT_EVENT_NAMES: &[&str] = &[
    "gen_ai.content.prompt",
    "gen_ai.user.message",
    "gen_ai.system.message",
    "gen_ai.tool.message",
    "gen_ai.content.completion",
    "gen_ai.assistant.message",
    "gen_ai.choice",
    "gen_ai.client.inference.operation.details",
];

const LLM_INFERENCE_DETAILS_CONTENT_KEYS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.output.messages",
    "gen_ai.system_instructions",
];

const LLM_PROVIDER_EXACT_HOSTS: &[(&str, &str)] = &[
    ("api.openai.com", "openai"),
    ("api.anthropic.com", "anthropic"),
    ("generativelanguage.googleapis.com", "gcp.gemini"),
    ("aiplatform.googleapis.com", "gcp.vertex_ai"),
    ("api.mistral.ai", "mistral_ai"),
    ("api.cohere.com", "cohere"),
    ("api.cohere.ai", "cohere"),
    ("api.groq.com", "groq"),
    ("api.deepseek.com", "deepseek"),
    ("api.x.ai", "x_ai"),
    ("api.perplexity.ai", "perplexity"),
    ("openrouter.ai", "openrouter"),
];

const AZURE_OPENAI_HOST_SUFFIXES: &[&str] = &[
    ".openai.azure.com",
    ".openai.azure.us",
    ".openai.azure.cn",
    ".cognitiveservices.azure.com",
    ".cognitiveservices.azure.us",
    ".cognitiveservices.azure.cn",
    ".services.ai.azure.com",
    ".services.ai.azure.us",
];

const AZURE_AI_INFERENCE_HOST_SUFFIXES: &[&str] =
    &[".models.ai.azure.com", ".inference.ai.azure.com"];

const VERTEX_AI_REGIONAL_HOST_SUFFIX: &str = "-aiplatform.googleapis.com";
const BEDROCK_RUNTIME_HOST_PREFIX: &str = "bedrock-runtime";
const AMAZON_HOST_SUFFIX: &str = ".amazonaws.com";

fn metric_source_of(name: &str) -> &'static str {
    let lower = name.trim().to_ascii_lowercase();
    for &(prefix, source) in LLM_METRIC_SOURCE_PREFIXES {
        if lower.starts_with(prefix) {
            return source;
        }
    }
    "genai"
}

fn llm_provider_of_host(host: &str) -> &'static str {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() {
        return "";
    }
    if AZURE_OPENAI_HOST_SUFFIXES.iter().any(|s| h.ends_with(s)) {
        return "azure.ai.openai";
    }
    if AZURE_AI_INFERENCE_HOST_SUFFIXES
        .iter()
        .any(|s| h.ends_with(s))
    {
        return "azure.ai.inference";
    }
    for &(exact, provider) in LLM_PROVIDER_EXACT_HOSTS {
        if h == exact {
            return provider;
        }
    }
    if h.ends_with(VERTEX_AI_REGIONAL_HOST_SUFFIX) {
        return "gcp.vertex_ai";
    }
    if h.starts_with(BEDROCK_RUNTIME_HOST_PREFIX) && h.ends_with(AMAZON_HOST_SUFFIX) {
        return "aws.bedrock";
    }
    ""
}

fn ms_to_iso(ms: i64) -> Option<String> {
    if ms <= 0 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn scrub_connection_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = trimmed.to_string();
    for prefix in ["Bearer ", "bearer ", "sk-", "x-api-key: ", "api-key: "] {
        while let Some(idx) = out.find(prefix) {
            let start = idx + prefix.len();
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '}'))
                .map_or(out.len(), |off| start + off);
            if end == start || &out[start..end] == "[REDACTED]" {
                break;
            }
            out.replace_range(start..end, "[REDACTED]");
        }
    }
    out
}

#[derive(Debug, Clone)]
struct PgLlmConnectionRow {
    id: String,
    name: String,
    provider: String,
    is_enabled: bool,
    service_id: Option<String>,
    last_pulled_at: Option<DateTime<Utc>>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    last_error: String,
    last_pull_result: Option<Value>,
}

async fn load_pg_connections(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    project_id: &str,
) -> Option<Vec<PgLlmConnectionRow>> {
    let pool = state.pg_pool()?;
    let project_uuid = Uuid::parse_str(project_id.trim()).ok()?;
    if let Some(table) = find_pg_table("LlmObservabilityConnection") {
        let props = interaction_props_for_caller(caller);
        let rbac = RbacEngine::new();
        if rbac
            .check_query_permissions(
                table,
                &Map::new(),
                None,
                None,
                &props,
                DatabaseRequestType::Read,
                None,
            )
            .is_err()
        {
            return None;
        }
    }
    let rows = match sqlx::query(
        r#"SELECT "_id"::text AS id,
                  COALESCE("name", '') AS name,
                  COALESCE("provider", '') AS provider,
                  COALESCE("isEnabled", true) AS is_enabled,
                  "serviceId"::text AS service_id,
                  "lastPulledAt" AS last_pulled_at,
                  "lastSuccessfulPullAt" AS last_successful_pull_at,
                  COALESCE("lastError", '') AS last_error,
                  "lastPullResult" AS last_pull_result
             FROM "LlmObservabilityConnection"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 100"#,
    )
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::debug!(error = %err, "llm_setup_check: failed to read LlmObservabilityConnection");
            return None;
        }
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(PgLlmConnectionRow {
            id: row.try_get("id").unwrap_or_default(),
            name: row.try_get("name").unwrap_or_default(),
            provider: row.try_get("provider").unwrap_or_default(),
            is_enabled: row.try_get("is_enabled").unwrap_or(true),
            service_id: row.try_get("service_id").ok().flatten(),
            last_pulled_at: row.try_get("last_pulled_at").ok().flatten(),
            last_successful_pull_at: row.try_get("last_successful_pull_at").ok().flatten(),
            last_error: row.try_get("last_error").unwrap_or_default(),
            last_pull_result: row.try_get("last_pull_result").ok().flatten(),
        });
    }
    Some(out)
}

#[derive(Debug, Clone)]
struct AppCallRow {
    service_id: String,
    provider: String,
    calls_recently: u64,
    calls_in_window: u64,
    answers_recently: u64,
    answers_with_content: u64,
    newest_at_ms: i64,
}

fn build_app_calls_statement(
    db: &str,
    project_id: &str,
    span_filter: &TelemetryServiceFilter,
    recent_start: DateTime<Utc>,
    range_from: DateTime<Utc>,
    range_to: DateTime<Utc>,
    window: Option<(DateTime<Utc>, DateTime<Utc>)>,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT toString(primaryEntityId) AS serviceId, ifNull(llmSystem, '') AS provider, \
         countIf(startTime >= ",
    );
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    stmt.push_sql(") AS callsRecently, ");
    if let Some((ws, we)) = window {
        stmt.push_sql("countIf(startTime >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(ws));
        stmt.push_sql(" AND startTime <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(we));
        stmt.push_sql(") AS callsInWindow, ");
    } else {
        stmt.push_sql("0 AS callsInWindow, ");
    }
    stmt.push_sql("countIf(startTime >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    stmt.push_sql(&format!(
        " AND {IS_ANSWER_SQL}) AS answersRecently, countIf(startTime >= "
    ));
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    stmt.push_sql(&format!(
        " AND {IS_ANSWER_SQL} AND ifNull(llmUserMessagePreview, '') != '') AS answersWithContent, \
         toUnixTimestamp(max(startTime)) * 1000 AS newestAtMs FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(range_from),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(range_to));
    stmt.push_sql(" AND retentionDate >= now()");
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY serviceId, provider ORDER BY callsRecently DESC LIMIT 500");
    stmt
}

fn build_newest_call_statement(
    db: &str,
    project_id: &str,
    span_filter: &TelemetryServiceFilter,
    before: DateTime<Utc>,
    tool_service_ids: &[String],
) -> Statement {
    let mut stmt = Statement::from_sql("SELECT toUnixTimestamp(startTime) * 1000 AS atMs FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime < ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(before));
    stmt.push_sql(" AND retentionDate >= now()");
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if !tool_service_ids.is_empty() {
        stmt.push_sql(" AND primaryEntityId NOT IN ");
        stmt.push_text_array_param(tool_service_ids, ParamOptions::plain());
    }
    stmt.push_sql(" ORDER BY startTime DESC LIMIT 1");
    stmt
}

fn build_uninstrumented_statement(
    db: &str,
    project_id: &str,
    span_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Statement {
    let from = now - ChronoDuration::hours(LLM_SETUP_CHECK_UNINSTRUMENTED_HOURS);
    let exact_hosts: Vec<String> = LLM_PROVIDER_EXACT_HOSTS
        .iter()
        .map(|(h, _)| (*h).to_string())
        .collect();
    let mut stmt = Statement::from_sql(
        "SELECT serviceId, host, count() AS calls FROM (\
         SELECT toString(primaryEntityId) AS serviceId, \
         lower(coalesce(\
           nullIf(attributes['server.address'], ''), \
           nullIf(attributes['net.peer.name'], ''), \
           nullIf(domain(concat('http://', attributes['http.host'])), ''), \
           nullIf(domain(attributes['url.full']), ''), \
           nullIf(domain(attributes['http.url']), ''), '')) AS host FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(from));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(now));
    stmt.push_sql(" AND kind = 'SPAN_KIND_CLIENT' AND isLlmSpan = 0 AND retentionDate >= now()");
    span_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(") WHERE host IN ");
    stmt.push_text_array_param(&exact_hosts, ParamOptions::plain());
    for suffix in AZURE_OPENAI_HOST_SUFFIXES
        .iter()
        .chain(AZURE_AI_INFERENCE_HOST_SUFFIXES.iter())
        .chain(std::iter::once(&VERTEX_AI_REGIONAL_HOST_SUFFIX))
    {
        stmt.push_sql(" OR endsWith(host, ");
        stmt.push_text_param(suffix, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt.push_sql(" OR (startsWith(host, ");
    stmt.push_text_param(BEDROCK_RUNTIME_HOST_PREFIX, ParamOptions::plain());
    stmt.push_sql(") AND endsWith(host, ");
    stmt.push_text_param(AMAZON_HOST_SUFFIX, ParamOptions::plain());
    stmt.push_sql(&format!(
        ")) GROUP BY serviceId, host ORDER BY calls DESC LIMIT {LLM_SETUP_CHECK_MAX_LIST}"
    ));
    stmt
}

fn build_content_in_logs_statement(
    db: &str,
    project_id: &str,
    log_filter: &TelemetryServiceFilter,
    recent_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Statement {
    let event_names: Vec<String> = LLM_CONTENT_EVENT_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let detail_keys: Vec<String> = LLM_INFERENCE_DETAILS_CONTENT_KEYS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut stmt = Statement::from_sql(format!(
        "SELECT attributes, if(length(ifNull(body, '')) > {LLM_MESSAGE_MAX_JSON_LENGTH}, '', ifNull(body, '')) AS body FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(recent_start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    stmt.push_sql(" AND retentionDate >= now() AND (attributes['event.name'] IN ");
    stmt.push_text_array_param(&event_names, ParamOptions::plain());
    stmt.push_sql(" OR (attributes['event.name'] = '' AND hasAny(attributeKeys, ");
    stmt.push_text_array_param(&detail_keys, ParamOptions::plain());
    stmt.push_sql(")))");
    log_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {LLM_SETUP_CHECK_CONTENT_LOG_SAMPLE}"
    ));
    stmt
}

fn build_metric_sources_statement(
    db: &str,
    project_id: &str,
    metric_filter: &TelemetryServiceFilter,
    recent_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT name, count() AS points, toUnixTimestamp64Milli(max(time)) AS newestAtMs FROM ",
    );
    stmt.push_identifier(db);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(recent_start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    stmt.push_sql(" AND retentionDate >= now() AND (name IN ");
    stmt.push_text_array_param(&all_llm_usage_metric_names(), ParamOptions::plain());
    for &(prefix, _) in LLM_METRIC_SOURCE_PREFIXES {
        stmt.push_sql(" OR startsWith(name, ");
        stmt.push_text_param(prefix, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    metric_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY name LIMIT 200");
    stmt
}

fn build_provider_usage_statement(
    db: &str,
    project_id: &str,
    metric_filter: &TelemetryServiceFilter,
    now: DateTime<Utc>,
) -> Statement {
    let since = now - ChronoDuration::days(LLM_SETUP_CHECK_PROVIDER_USAGE_DAYS);
    let metric_names: Vec<String> = LLM_PROVIDER_USAGE_METRIC_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut stmt = Statement::from_sql("SELECT attributes[");
    stmt.push_text_param(LLM_CONNECTION_ID_ATTRIBUTE, ParamOptions::plain());
    stmt.push_sql("] AS connectionId, toUnixTimestamp64Milli(max(time)) AS newestAtMs FROM ");
    stmt.push_identifier(db);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND name IN ");
    stmt.push_text_array_param(&metric_names, ParamOptions::plain());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(now));
    stmt.push_sql(" AND value > 0 AND retentionDate >= now()");
    metric_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY connectionId LIMIT 200");
    stmt
}

fn has_content_in_log_rows(rows: &[Value]) -> bool {
    rows.iter().filter_map(Value::as_object).any(|o| {
        let attrs = o.get("attributes");
        let body_str = o.get("body").and_then(Value::as_str).unwrap_or("");
        let event_name = attrs
            .and_then(|a| a.get("event.name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut ev_attrs = attrs
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if !body_str.trim().is_empty() && !ev_attrs.contains_key("gen_ai.event.content") {
            if let Ok(parsed) = serde_json::from_str::<Value>(body_str) {
                if let Some(obj) = parsed.as_object() {
                    for (k, v) in obj {
                        ev_attrs.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                } else {
                    ev_attrs.insert("content".into(), parsed);
                }
            } else {
                ev_attrs.insert("content".into(), Value::String(body_str.to_string()));
            }
        }
        let event = json!({
            "name": event_name,
            "attributes": Value::Object(ev_attrs),
        });
        let content = read_call_content(attrs, &[event]);
        !content.system_instructions.is_empty()
            || !content.input.is_empty()
            || !content.output.is_empty()
    })
}

fn format_connection_json(
    conn: &PgLlmConnectionRow,
    newest_usage_at_ms: i64,
    tool_calls_recently: Option<u64>,
) -> Value {
    let is_tool = COMPANY_TOOL_PROVIDERS.contains(&conn.provider.as_str());
    let result_obj = conn.last_pull_result.as_ref().and_then(Value::as_object);
    let last_read_newest_ms = result_obj
        .and_then(|r| r.get("newestUsageDay"))
        .and_then(|v| parse_datetime_value(v).ok())
        .map_or(0, |dt| dt.timestamp_millis());
    let newest_raw = newest_usage_at_ms.max(last_read_newest_ms);
    let newest_day_ms = if newest_raw > 0 {
        (newest_raw / DAY_IN_MS) * DAY_IN_MS
    } else {
        0
    };
    let resources = if is_tool {
        Value::Null
    } else {
        result_obj
            .and_then(|r| r.get("resources"))
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map_or(Value::Null, |f| json!(f.round() as u64))
    };
    let read_since = if is_tool {
        Value::Null
    } else {
        result_obj
            .and_then(|r| r.get("readSince"))
            .and_then(|v| parse_datetime_value(v).ok())
            .map_or(Value::Null, |dt| {
                json!(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
            })
    };
    let scrubbed_error = scrub_connection_error(&conn.last_error);
    let failure_kind = if !scrubbed_error.is_empty()
        && result_obj
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            == Some("failed")
    {
        result_obj
            .and_then(|r| r.get("failureKind"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let mut obj = Map::new();
    obj.insert("connectionId".into(), json!(conn.id));
    obj.insert("name".into(), json!(conn.name));
    obj.insert("provider".into(), json!(conn.provider));
    obj.insert(
        "kind".into(),
        json!(if is_tool {
            "company-tool"
        } else {
            "provider-account"
        }),
    );
    obj.insert("isEnabled".into(), json!(conn.is_enabled));
    obj.insert(
        "lastReadAt".into(),
        conn.last_pulled_at.map_or(Value::Null, |dt| {
            json!(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        }),
    );
    obj.insert(
        "lastSuccessfulReadAt".into(),
        conn.last_successful_pull_at.map_or(Value::Null, |dt| {
            json!(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        }),
    );
    obj.insert("lastError".into(), json!(scrubbed_error));
    if let Some(fk) = failure_kind {
        obj.insert("failureKind".into(), json!(fk));
    }
    obj.insert(
        "newestUsageAt".into(),
        if is_tool {
            Value::Null
        } else {
            ms_to_iso(newest_day_ms).map_or(Value::Null, Value::String)
        },
    );
    obj.insert("resources".into(), resources);
    obj.insert("readSince".into(), read_since);
    obj.insert(
        "callsRecently".into(),
        if is_tool {
            json!(tool_calls_recently.unwrap_or(0))
        } else {
            Value::Null
        },
    );
    Value::Object(obj)
}

struct AppsDiagnosticsCtx<'a> {
    st: &'a AnalyticsApiState,
    qs: &'a QuerySettings,
    project_id: &'a str,
    span_filter: &'a TelemetryServiceFilter,
    log_filter: Option<&'a TelemetryServiceFilter>,
    tool_service_ids: &'a HashSet<String>,
    recent_start: DateTime<Utc>,
    range_from: DateTime<Utc>,
    now: DateTime<Utc>,
    has_window: bool,
}

async fn build_apps_diagnostics_json(ctx: &AppsDiagnosticsCtx<'_>, rows: &[AppCallRow]) -> Value {
    let mut calls_recently = 0u64;
    let mut calls_in_window = 0u64;
    let mut answers_recently = 0u64;
    let mut answers_with_content = 0u64;
    let mut newest_at_ms = 0i64;
    let mut svc_map: HashMap<String, (u64, i64)> = HashMap::new();
    let mut prov_map: HashMap<String, u64> = HashMap::new();

    for row in rows {
        if ctx
            .tool_service_ids
            .contains(&row.service_id.to_ascii_lowercase())
        {
            continue;
        }
        calls_recently = calls_recently.saturating_add(row.calls_recently);
        calls_in_window = calls_in_window.saturating_add(row.calls_in_window);
        answers_recently = answers_recently.saturating_add(row.answers_recently);
        answers_with_content = answers_with_content.saturating_add(row.answers_with_content);
        newest_at_ms = newest_at_ms.max(row.newest_at_ms);

        if row.calls_recently > 0 && !row.service_id.is_empty() {
            let entry = svc_map.entry(row.service_id.clone()).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(row.calls_recently);
            entry.1 = entry.1.max(row.newest_at_ms);
        }
        if row.calls_recently > 0 {
            let norm_prov = normalize_llm_provider(&row.provider);
            *prov_map.entry(norm_prov).or_insert(0) += row.calls_recently;
        }
    }

    let app_calls_in_range = calls_recently.saturating_add(calls_in_window);
    let tool_ids_vec: Vec<String> = ctx.tool_service_ids.iter().cloned().collect();
    let db = ctx.st.client.database();

    let newest_before_fut = async {
        if newest_at_ms > 0 || ctx.span_filter.denies_all() {
            return 0i64;
        }
        let stmt = build_newest_call_statement(
            db,
            ctx.project_id,
            ctx.span_filter,
            ctx.range_from,
            &tool_ids_vec,
        );
        ctx.st
            .client
            .query_statement_json_values(&stmt, ctx.qs)
            .await
            .ok()
            .and_then(|r| r.first().and_then(|o| json_to_i64(o.get("atMs"))))
            .unwrap_or(0)
    };

    let uninstrumented_fut = async {
        if app_calls_in_range > 0 || ctx.span_filter.denies_all() {
            return None;
        }
        let stmt = build_uninstrumented_statement(db, ctx.project_id, ctx.span_filter, ctx.now);
        let rows = ctx
            .st
            .client
            .query_statement_json_values(&stmt, ctx.qs)
            .await
            .ok()?;
        let items: Vec<Value> = rows
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|o| {
                let host = o.get("host").and_then(Value::as_str).unwrap_or("");
                let provider = llm_provider_of_host(host);
                let calls = json_to_u64(o.get("calls"));
                if provider.is_empty() || calls == 0 {
                    return None;
                }
                Some(json!({
                    "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                    "host": host,
                    "provider": provider,
                    "calls": calls,
                }))
            })
            .take(LLM_SETUP_CHECK_MAX_LIST)
            .collect();
        Some(items)
    };

    let content_logs_fut = async {
        if answers_recently == 0 || answers_with_content > 0 {
            return None;
        }
        let lf = ctx.log_filter?;
        let stmt =
            build_content_in_logs_statement(db, ctx.project_id, lf, ctx.recent_start, ctx.now);
        let rows = ctx
            .st
            .client
            .query_statement_json_values(&stmt, ctx.qs)
            .await
            .ok()?;
        Some(has_content_in_log_rows(&rows))
    };

    let (newest_before_ms, uninstrumented, content_in_logs) =
        tokio::join!(newest_before_fut, uninstrumented_fut, content_logs_fut);

    let mut services: Vec<(String, u64, i64)> = svc_map
        .into_iter()
        .map(|(sid, (c, ms))| (sid, c, ms))
        .collect();
    services.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let services_json: Vec<Value> = services
        .into_iter()
        .take(LLM_SETUP_CHECK_MAX_LIST)
        .map(|(sid, calls, ms)| {
            json!({
                "serviceId": sid,
                "calls": calls,
                "newestAt": ms_to_iso(ms),
            })
        })
        .collect();

    let mut providers: Vec<(String, u64)> = prov_map.into_iter().collect();
    providers.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let providers_json: Vec<Value> = providers
        .into_iter()
        .take(LLM_SETUP_CHECK_MAX_LIST)
        .map(|(name, calls)| json!({ "name": name, "calls": calls }))
        .collect();

    json!({
        "callsInWindow": ctx.has_window.then_some(calls_in_window),
        "callsRecently": calls_recently,
        "newestCallAt": ms_to_iso(newest_at_ms.max(newest_before_ms)),
        "services": services_json,
        "providers": providers_json,
        "answersRecently": answers_recently,
        "answersWithContent": answers_with_content,
        "contentInLogs": content_in_logs,
        "uninstrumented": uninstrumented,
    })
}

fn format_metrics_summary_json(metric_rows: Option<&[Value]>) -> Value {
    let Some(rows) = metric_rows else {
        return Value::Null;
    };
    let mut by_source: HashMap<&'static str, (u64, i64)> = HashMap::new();
    for o in rows.iter().filter_map(Value::as_object) {
        let name = o.get("name").and_then(Value::as_str).unwrap_or("");
        let src = metric_source_of(name);
        let pts = json_to_u64(o.get("points"));
        let ms = json_to_i64(o.get("newestAtMs")).unwrap_or(0);
        let entry = by_source.entry(src).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(pts);
        entry.1 = entry.1.max(ms);
    }
    let mut list: Vec<(&'static str, u64, i64)> = by_source
        .into_iter()
        .map(|(s, (p, ms))| (s, p, ms))
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    Value::Array(
        list.into_iter()
            .map(|(src, pts, ms)| {
                json!({
                    "source": src,
                    "points": pts,
                    "newestAt": ms_to_iso(ms),
                })
            })
            .collect(),
    )
}

fn format_connections_summary_json(
    pg_connections: Option<&[PgLlmConnectionRow]>,
    provider_rows: Option<&[Value]>,
    app_rows: Option<&[AppCallRow]>,
    tool_service_ids: &HashSet<String>,
) -> Value {
    let mut newest_usage_by_conn: HashMap<String, i64> = HashMap::new();
    for o in provider_rows
        .iter()
        .flat_map(|r| r.iter())
        .filter_map(Value::as_object)
    {
        let cid = o
            .get("connectionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let ms = json_to_i64(o.get("newestAtMs")).unwrap_or(0);
        if !cid.is_empty() && ms > 0 {
            let entry = newest_usage_by_conn.entry(cid).or_insert(0);
            *entry = (*entry).max(ms);
        }
    }

    let mut tool_calls_by_svc: HashMap<String, u64> = HashMap::new();
    for row in app_rows.iter().flat_map(|r| r.iter()) {
        let sid = row.service_id.to_ascii_lowercase();
        if tool_service_ids.contains(&sid) {
            *tool_calls_by_svc.entry(sid).or_insert(0) += row.calls_recently;
        }
    }

    match pg_connections {
        Some(conns) => Value::Array(
            conns
                .iter()
                .map(|c| {
                    let newest_ms = newest_usage_by_conn
                        .get(&c.id.to_ascii_lowercase())
                        .copied()
                        .unwrap_or(0);
                    let tool_calls = app_rows.map(|_| {
                        c.service_id
                            .as_deref()
                            .and_then(|s| tool_calls_by_svc.get(&s.to_ascii_lowercase()).copied())
                            .unwrap_or(0)
                    });
                    format_connection_json(c, newest_ms, tool_calls)
                })
                .collect(),
        ),
        None => Value::Array(Vec::new()),
    }
}

pub(in crate::telemetry_api) async fn llm_setup_check(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (caller, project_id, span_scope) =
        authorize_guarded_caller(&h, Some(&b), SIG_TRACE.table, "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&b);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested = extract_opt_string_vec(&body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&body, "telemetryServiceIds"))
        .or_else(|| {
            body.get("serviceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
        });
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let span_filter = span_scope.to_service_filter(requested.as_deref(), excluded.as_deref());
    let metric_filter = optional_secondary_signal_filter(
        &h,
        &b,
        SIG_METRIC,
        requested.as_deref(),
        excluded.as_deref(),
    )
    .await?;
    let log_filter = optional_secondary_signal_filter(
        &h,
        &b,
        SIG_LOG,
        requested.as_deref(),
        excluded.as_deref(),
    )
    .await?;

    let now = Utc::now();
    let recent_start = now - ChronoDuration::days(LLM_SETUP_CHECK_RECENT_DAYS);
    let window_start = body
        .get("startTime")
        .and_then(|v| parse_datetime_value(v).ok());
    let window_end = body
        .get("endTime")
        .and_then(|v| parse_datetime_value(v).ok());
    let window = match (window_start, window_end) {
        (Some(ws), Some(we)) if ws <= we => Some((ws, we)),
        _ => None,
    };
    let range_from = window.map_or(recent_start, |(ws, _)| ws.min(recent_start));
    let range_to = window.map_or(now, |(_, we)| we.max(now));

    let pg_connections = load_pg_connections(&st, &caller, &project_id).await;
    let tool_service_ids: HashSet<String> = pg_connections
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| COMPANY_TOOL_PROVIDERS.contains(&c.provider.as_str()))
        .filter_map(|c| c.service_id.as_deref().map(|s| s.to_ascii_lowercase()))
        .collect();

    let db = st.client.database();
    let qs = QuerySettings::interactive().with_bound_scan_memory(true);

    let app_fut = async {
        if span_filter.denies_all() {
            return Some(Vec::<AppCallRow>::new());
        }
        let stmt = build_app_calls_statement(
            db,
            &project_id,
            &span_filter,
            recent_start,
            range_from,
            range_to,
            window,
        );
        match st.client.query_statement_json_values(&stmt, &qs).await {
            Ok(rows) => Some(
                rows.iter()
                    .filter_map(Value::as_object)
                    .map(|o| AppCallRow {
                        service_id: o
                            .get("serviceId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        provider: o
                            .get("provider")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        calls_recently: json_to_u64(o.get("callsRecently")),
                        calls_in_window: json_to_u64(o.get("callsInWindow")),
                        answers_recently: json_to_u64(o.get("answersRecently")),
                        answers_with_content: json_to_u64(o.get("answersWithContent")),
                        newest_at_ms: json_to_i64(o.get("newestAtMs")).unwrap_or(0),
                    })
                    .collect(),
            ),
            Err(err) => {
                tracing::debug!(error = %err, "llm_setup_check: app calls read failed");
                None
            }
        }
    };

    let metric_fut = async {
        let Some(ref mf) = metric_filter else {
            // Preserve empty metrics list when caller lacks MetricItemV3 permission.
            return Some(Vec::<Value>::new());
        };
        let stmt = build_metric_sources_statement(db, &project_id, mf, recent_start, now);
        match st.client.query_statement_json_values(&stmt, &qs).await {
            Ok(rows) => Some(rows),
            Err(err) => {
                tracing::debug!(error = %err, "llm_setup_check: metrics read failed");
                None
            }
        }
    };

    let provider_fut = async {
        let mf = metric_filter.as_ref()?;
        let stmt = build_provider_usage_statement(db, &project_id, mf, now);
        st.client.query_statement_json_values(&stmt, &qs).await.ok()
    };

    let (app_rows, metric_rows, provider_rows) = tokio::join!(app_fut, metric_fut, provider_fut);

    // Secondary probes conditioned on `app_rows` (only run when needed!).
    let apps_json = if let Some(ref rows) = app_rows {
        let apps_ctx = AppsDiagnosticsCtx {
            st: &st,
            qs: &qs,
            project_id: &project_id,
            span_filter: &span_filter,
            log_filter: log_filter.as_ref(),
            tool_service_ids: &tool_service_ids,
            recent_start,
            range_from,
            now,
            has_window: window.is_some(),
        };
        build_apps_diagnostics_json(&apps_ctx, rows).await
    } else {
        Value::Null
    };

    let metrics_json = format_metrics_summary_json(metric_rows.as_deref());

    let connections_json = format_connections_summary_json(
        pg_connections.as_deref(),
        provider_rows.as_deref(),
        app_rows.as_deref(),
        &tool_service_ids,
    );

    Ok((
        StatusCode::OK,
        Json(json!({
            "checkedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            "apps": apps_json,
            "metrics": metrics_json,
            "connections": connections_json,
        })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_check_metric_sources_hosts_and_secret_scrubbing_match_node() {
        assert_eq!(metric_source_of("copilot_chat.tokens"), "copilot");
        assert_eq!(metric_source_of("copilot.tokens"), "genai");
        assert_eq!(metric_source_of("claude_code.cost.usage"), "claude-code");
        assert_eq!(metric_source_of("codex.turn.cost_microusd"), "codex");
        assert_eq!(metric_source_of("gemini_cli.tokens"), "gemini-cli");
        assert_eq!(metric_source_of("cursor.cost.usage"), "cursor");
        assert_eq!(metric_source_of("gen_ai.client.token.usage"), "genai");

        assert_eq!(llm_provider_of_host("api.openai.com"), "openai");
        assert_eq!(
            llm_provider_of_host("myres.openai.azure.com"),
            "azure.ai.openai"
        );
        assert_eq!(
            llm_provider_of_host("us-central1-aiplatform.googleapis.com"),
            "gcp.vertex_ai"
        );
        assert_eq!(
            llm_provider_of_host("bedrock-runtime.us-east-1.amazonaws.com"),
            "aws.bedrock"
        );
        assert_eq!(llm_provider_of_host("example.com"), "");

        let scrubbed =
            scrub_connection_error("401 failed with Bearer secret_abc123 and sk-live999");
        assert!(!scrubbed.contains("secret_abc123"));
        assert!(!scrubbed.contains("live999"));
    }
}
