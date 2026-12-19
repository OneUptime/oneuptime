//! Complete `TelemetryAPI` routes (`/telemetry/*` and `/network-traffic/*`),
//! with tenant/RBAC/`@OwnedThrough` scoping, full per-signal filter builders,
//! parameterized ClickHouse SQL, parallel per-facet timeouts, streaming exports,
//! monitor previews, error pattern clustering, LLM observability usage & setup checks,
//! and delegates to [`crate::profiles_api`], [`crate::product_analytics_api`],
//! [`crate::network_traffic_api`], [`crate::session_replay`], [`crate::llm_conversations`],
//! and [`crate::source_maps`].

use crate::base_api::{rows_to_csv, schema_table, serialize_analytics_row_for_wire};
use crate::caller::RequestCaller;
use crate::llm_conversations::{llm_answer_stats, llm_conversation, llm_conversations};
use crate::network_traffic;
use crate::network_traffic_api::{network_traffic_usage_list, network_traffic_usage_summary};
use crate::pprof::{
    encode_and_compress_pprof, hydrate_profile_sample_rows, PprofProfile, PprofSample,
};
use crate::product_analytics_api::{
    rum_pa_breakdown, rum_pa_event_breakdown, rum_pa_event_names, rum_pa_event_properties,
    rum_pa_event_trend, rum_pa_funnel, rum_pa_people, rum_pa_person, rum_pa_retention,
    rum_pa_summary, rum_pa_trend,
};
use crate::profiles_api::{
    profiles_breakdown, profiles_diff_flamegraph, profiles_flamegraph,
    profiles_function_comparison, profiles_function_focus, profiles_function_list,
    profiles_monitor_preview, profiles_profile_types, profiles_service_activity,
    profiles_service_hot_spots, profiles_trace_presence,
};
use crate::query_rewrites::{
    append_resource_scopes_to_statement, resolve_resource_entity_scopes,
    EXCLUDED_RESOURCE_FILTERS_KEY, RESOURCE_FILTERS_KEY,
};
use crate::scope::{
    authorize_and_scope_query, CallerContext, OperationKind, TelemetryReadScope,
    TelemetryServiceFilter,
};
use crate::session_replay::{
    exceptions_hashed_address_search, logs_hashed_address_search, rum_replay_chunks,
    rum_replay_for_exception, rum_replay_heartbeat, rum_replay_ingest_status, rum_replay_list,
    rum_replay_manifest, rum_replay_resolve, rum_replay_summaries, rum_replay_target,
    rum_replay_user_flow, rum_replay_users, rum_replay_views, traces_hashed_address_search,
};
use crate::source_maps::resolve_stack_trace_handler;
use crate::{attach_request_id, AnalyticsApiError, AnalyticsApiState};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{
    all_mutable_metric_names, append_attribute_filters, bare_identifier, escape_ilike_pattern,
    format_clickhouse_datetime, is_mutable_metric_name, parse_datetime_value, rows_with_attribute,
    validate_and_canonicalize_timezone, ChParamType, ParamOptions, QuerySettings, Statement,
};
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use ou_telemetry::mobile_app_telemetry::STORED_APP_INSTALL_SQL;
use ou_wire::copy_safe_json_value;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::task::JoinSet;
use uuid::Uuid;

/// Telemetry signal descriptor binding each `/telemetry/<signal>/*` route family
/// to its ClickHouse table and timestamp/resource columns.
#[derive(Debug, Clone, Copy)]
struct SignalSpec {
    table: &'static str,
    ts_col: &'static str,
    resource_col: &'static str,
    has_retention: bool,
}

const SIG_LOG: SignalSpec = SignalSpec {
    table: "LogItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_TRACE: SignalSpec = SignalSpec {
    table: "SpanItemV3",
    ts_col: "startTime",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_METRIC: SignalSpec = SignalSpec {
    table: "MetricItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_EXCEPTION: SignalSpec = SignalSpec {
    table: "ExceptionItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_SECURITY: SignalSpec = SignalSpec {
    table: "SecurityEventItemV1",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_PROFILE: SignalSpec = SignalSpec {
    table: "ProfileItemV3",
    ts_col: "startTime",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_PROFILE_SAMPLE: SignalSpec = SignalSpec {
    table: "ProfileSampleItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
};

/// Builds the complete `TelemetryAPI` Axum router (all `/telemetry/*` and
/// `/network-traffic/*` endpoints). `/telemetry/service-dependency-timeseries`,
/// `/telemetry/service-operational-status` and `/receiving-gaps` are Node's
/// BaseAPI routes, not `TelemetryAPI`'s: `ou_domain_platform` answers them.
pub fn build_telemetry_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        // Attributes & Hashed Address Search
        .route("/telemetry/logs/get-attributes", post(logs_get_attributes))
        .route(
            "/telemetry/logs/get-attribute-values",
            post(logs_get_attribute_values),
        )
        .route(
            "/telemetry/logs/hashed-address-search",
            post(logs_hashed_address_search),
        )
        .route(
            "/telemetry/metrics/get-attributes",
            post(metrics_get_attributes),
        )
        .route(
            "/telemetry/metrics/get-attribute-values",
            post(metrics_get_attribute_values),
        )
        .route(
            "/telemetry/traces/get-attributes",
            post(traces_get_attributes),
        )
        .route(
            "/telemetry/traces/get-attribute-values",
            post(traces_get_attribute_values),
        )
        .route(
            "/telemetry/traces/hashed-address-search",
            post(traces_hashed_address_search),
        )
        .route(
            "/telemetry/exceptions/get-attributes",
            post(exceptions_get_attributes),
        )
        .route(
            "/telemetry/exceptions/get-attribute-values",
            post(exceptions_get_attribute_values),
        )
        .route(
            "/telemetry/exceptions/hashed-address-search",
            post(exceptions_hashed_address_search),
        )
        .route(
            "/telemetry/security-events/get-attributes",
            post(security_events_get_attributes),
        )
        .route(
            "/telemetry/security-events/get-attribute-values",
            post(security_events_get_attribute_values),
        )
        .route(
            "/telemetry/profiles/get-attributes",
            post(profiles_get_attributes),
        )
        // Logs
        .route("/telemetry/logs/histogram", post(logs_histogram))
        .route("/telemetry/logs/facets", post(logs_facets))
        .route("/telemetry/logs/analytics", post(logs_analytics))
        .route("/telemetry/logs/error-patterns", post(logs_error_patterns))
        .route(
            "/telemetry/logs/error-pattern-correlation",
            post(logs_error_pattern_correlation),
        )
        .route("/telemetry/logs/export", post(logs_export))
        .route("/telemetry/logs/context", post(logs_context))
        .route(
            "/telemetry/logs/drop-filter-estimate",
            post(logs_drop_filter_estimate),
        )
        .route(
            "/telemetry/logs/monitor-preview",
            post(logs_monitor_preview),
        )
        // Traces
        .route("/telemetry/traces/histogram", post(traces_histogram))
        .route("/telemetry/traces/health", post(traces_health))
        .route("/telemetry/traces/facets", post(traces_facets))
        .route("/telemetry/traces/analytics", post(traces_analytics))
        .route(
            "/telemetry/traces/session-count",
            post(traces_session_count),
        )
        .route(
            "/telemetry/traces/monitor-preview",
            post(traces_monitor_preview),
        )
        // LLM Observability
        .route("/telemetry/llm/conversations", post(llm_conversations))
        .route("/telemetry/llm/conversation", post(llm_conversation))
        .route("/telemetry/llm/answer-stats", post(llm_answer_stats))
        .route("/telemetry/llm/metric-usage", post(llm_metric_usage))
        .route("/telemetry/llm/usage", post(llm_usage))
        .route("/telemetry/llm/setup-check", post(llm_setup_check))
        // Metrics
        .route("/telemetry/metrics/facets", post(metrics_facets))
        .route(
            "/telemetry/metrics/has-exemplars",
            post(metrics_has_exemplars),
        )
        .route("/telemetry/metrics/for-trace", post(metrics_for_trace))
        // Exceptions
        .route(
            "/telemetry/exceptions/histogram",
            post(exceptions_histogram),
        )
        .route("/telemetry/exceptions/facets", post(exceptions_facets))
        .route(
            "/telemetry/exceptions/session-count",
            post(exceptions_session_count),
        )
        .route(
            "/telemetry/exceptions/resolve-stack-trace",
            post(resolve_stack_trace_handler),
        )
        .route(
            "/telemetry/exceptions/monitor-preview",
            post(exceptions_monitor_preview),
        )
        .route(
            "/telemetry/exceptions/monitor-preview/list",
            post(exceptions_monitor_preview_list),
        )
        // Profiles
        .route("/telemetry/profiles/flamegraph", post(profiles_flamegraph))
        .route(
            "/telemetry/profiles/function-list",
            post(profiles_function_list),
        )
        .route(
            "/telemetry/profiles/service-hot-spots",
            post(profiles_service_hot_spots),
        )
        .route(
            "/telemetry/profiles/service-activity",
            post(profiles_service_activity),
        )
        .route(
            "/telemetry/profiles/{profileId}/pprof",
            get(profiles_get_pprof),
        )
        .route(
            "/telemetry/profiles/diff-flamegraph",
            post(profiles_diff_flamegraph),
        )
        .route(
            "/telemetry/profiles/function-focus",
            post(profiles_function_focus),
        )
        .route("/telemetry/profiles/breakdown", post(profiles_breakdown))
        .route(
            "/telemetry/profiles/function-comparison",
            post(profiles_function_comparison),
        )
        .route(
            "/telemetry/profiles/profile-types",
            post(profiles_profile_types),
        )
        .route(
            "/telemetry/profiles/monitor-preview",
            post(profiles_monitor_preview),
        )
        .route(
            "/telemetry/profiles/trace-presence",
            post(profiles_trace_presence),
        )
        // RUM Session Replay
        .route("/telemetry/rum/session-replay/list", post(rum_replay_list))
        .route(
            "/telemetry/rum/session-replay/summaries",
            post(rum_replay_summaries),
        )
        .route(
            "/telemetry/rum/session-replay/resolve",
            post(rum_replay_resolve),
        )
        .route(
            "/telemetry/rum/session-replay/users",
            post(rum_replay_users),
        )
        .route(
            "/telemetry/rum/session-replay/user-flow",
            post(rum_replay_user_flow),
        )
        .route(
            "/telemetry/rum/session-replay/manifest",
            post(rum_replay_manifest),
        )
        .route(
            "/telemetry/rum/session-replay/chunks",
            post(rum_replay_chunks),
        )
        .route(
            "/telemetry/rum/session-replay/heartbeat",
            post(rum_replay_heartbeat),
        )
        .route(
            "/telemetry/rum/session-replay/ingest-status",
            post(rum_replay_ingest_status),
        )
        .route(
            "/telemetry/rum/session-replay/views",
            post(rum_replay_views),
        )
        .route(
            "/telemetry/rum/session-replay/for-exception",
            post(rum_replay_for_exception),
        )
        .route(
            "/telemetry/rum/session-replay/target",
            post(rum_replay_target),
        )
        // RUM Product Analytics
        .route(
            "/telemetry/rum/product-analytics/summary",
            post(rum_pa_summary),
        )
        .route("/telemetry/rum/product-analytics/trend", post(rum_pa_trend))
        .route(
            "/telemetry/rum/product-analytics/breakdown",
            post(rum_pa_breakdown),
        )
        .route(
            "/telemetry/rum/product-analytics/people",
            post(rum_pa_people),
        )
        .route(
            "/telemetry/rum/product-analytics/person",
            post(rum_pa_person),
        )
        .route(
            "/telemetry/rum/product-analytics/event-names",
            post(rum_pa_event_names),
        )
        .route(
            "/telemetry/rum/product-analytics/event-trend",
            post(rum_pa_event_trend),
        )
        .route(
            "/telemetry/rum/product-analytics/event-breakdown",
            post(rum_pa_event_breakdown),
        )
        .route(
            "/telemetry/rum/product-analytics/event-properties",
            post(rum_pa_event_properties),
        )
        .route(
            "/telemetry/rum/product-analytics/funnel",
            post(rum_pa_funnel),
        )
        .route(
            "/telemetry/rum/product-analytics/retention",
            post(rum_pa_retention),
        )
        // Network Traffic
        .route("/network-traffic/summary", post(network_traffic::summary))
        .route(
            "/network-traffic/find-address",
            post(network_traffic::find_address),
        )
        .route(
            "/network-traffic/usage-summary",
            post(network_traffic_usage_summary),
        )
        .route(
            "/network-traffic/usage-list",
            post(network_traffic_usage_list),
        )
        .with_state(state)
        .layer(axum::middleware::from_fn(attach_request_id))
}

// ============================================================================
// Shared Scoping, Filtering, Parsing & SQL Building Helpers
// ============================================================================

struct ScopedSignalRequest {
    project_id: String,
    service_filter: TelemetryServiceFilter,
    resource_scopes: Vec<Value>,
    body: Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

async fn prepare_signal_request_with_default_hours(
    headers: &RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_lookback_hours: i64,
) -> Result<ScopedSignalRequest, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(headers, Some(&raw_body), sig.table, "Invalid Project ID").await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested = extract_opt_string_vec(&body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&body, "telemetryServiceIds"))
        .or_else(|| extract_opt_string_vec(&body, "rumApplicationIds"))
        .or_else(|| extract_opt_string_vec(&body, "networkDeviceIds"));
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let resource_scopes = if matches!(sig.table, "LogItemV3" | "SpanItemV3" | "ExceptionItemV3")
        && (body.contains_key(RESOURCE_FILTERS_KEY)
            || body.contains_key(EXCLUDED_RESOURCE_FILTERS_KEY))
    {
        resolve_resource_entity_scopes(
            body.get(RESOURCE_FILTERS_KEY),
            body.get(EXCLUDED_RESOURCE_FILTERS_KEY),
            headers.pg_pool(),
            Some(&project_id),
        )
        .await
    } else {
        Vec::new()
    };

    let now = Utc::now();
    let end = body
        .get("endTime")
        .or_else(|| body.get("endsAt"))
        .or_else(|| body.get("endDate"))
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(now);
    let start = body
        .get("startTime")
        .or_else(|| body.get("startsAt"))
        .or_else(|| body.get("startDate"))
        .and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or_else(|| end - ChronoDuration::hours(default_lookback_hours));

    Ok(ScopedSignalRequest {
        project_id,
        service_filter,
        resource_scopes,
        body,
        start,
        end,
    })
}

async fn prepare_signal_request(
    headers: &RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<ScopedSignalRequest, AnalyticsApiError> {
    prepare_signal_request_with_default_hours(headers, raw_body, sig, 1).await
}

/// The project a read of `table`'s signal names, and what of it the caller
/// may read, refused as Node refuses a read on its guarded routes (telemetry,
/// Prometheus and Loki).
pub(crate) async fn authorize_guarded_read(
    headers: &RequestCaller,
    body: Option<&Value>,
    table: &str,
    no_project: &str,
) -> Result<(String, TelemetryReadScope), AnalyticsApiError> {
    let (_caller, project_id, scope) =
        authorize_guarded_caller(headers, body, table, no_project).await?;
    Ok((project_id, scope))
}

/// Like [`authorize_guarded_read`], also returning the resolved [`CallerContext`].
pub(crate) async fn authorize_guarded_caller(
    headers: &RequestCaller,
    body: Option<&Value>,
    table: &str,
    no_project: &str,
) -> Result<(CallerContext, String, TelemetryReadScope), AnalyticsApiError> {
    let table = schema_table(table)?;
    let caller = headers.caller_for(body, table, OperationKind::Read).await?;
    authorize_guarded_reader(caller, table, no_project)
}

/// [`authorize_guarded_caller`] for a caller already told apart: a route that answers
/// `UserMiddleware`'s own refusals before anything else holds the caller to `table`'s read
/// scope later.
pub(crate) fn authorize_guarded_reader(
    caller: CallerContext,
    table: &ChTableDescriptor,
    no_project: &str,
) -> Result<(CallerContext, String, TelemetryReadScope), AnalyticsApiError> {
    if caller.is_anonymous() {
        return Err(AnalyticsApiError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.into(),
        ));
    }
    if caller.tenant_id.is_none() && !(caller.is_root || caller.is_master_admin) {
        return Err(AnalyticsApiError::NotAuthorized(
            "Project ID is required to access this resource.".into(),
        ));
    }
    let mut dummy_query = Map::new();
    let scope =
        authorize_and_scope_query(&caller, table, OperationKind::Read, &mut dummy_query, &[])
            .map_err(|_| refused_as_nodes_guard(&caller))?;
    let project_id = caller
        .tenant_id
        .clone()
        .ok_or(AnalyticsApiError::BadData(no_project.to_string()))?;
    Ok((caller, project_id, scope))
}

const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

fn refused_as_nodes_guard(caller: &CallerContext) -> AnalyticsApiError {
    AnalyticsApiError::NotAuthorized(
        if caller.permissions.is_empty() {
            "You do not have permission to access this project."
        } else {
            "You do not have the required permission to perform this action."
        }
        .into(),
    )
}

pub(crate) fn json_to_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|i| i.max(0) as u64))
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub(crate) fn json_to_i64(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(crate) fn json_to_f64(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub(crate) fn extract_opt_string_vec(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    body.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| {
                v.as_str().or_else(|| {
                    v.as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                })
            })
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    })
}

fn extract_group_by_vec(body: &Map<String, Value>) -> Vec<String> {
    match body.get("groupBy") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_string()]
            }
        }
        _ => Vec::new(),
    }
}

pub(crate) fn validate_attribute_key(key: &str) -> Result<(), ou_db_ch::ClickHouseError> {
    if key.is_empty() || key.len() > 256 || key.contains('\0') {
        return Err(ou_db_ch::ClickHouseError::BadQuery(format!(
            "Invalid attribute key: {key:?}"
        )));
    }
    Ok(())
}

fn format_bucket_iso(val: Option<&Value>) -> String {
    val.and_then(|v| parse_datetime_value(v).ok())
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| val.and_then(Value::as_str).unwrap_or("").to_string())
}

/// Computes Node's default histogram bucket size in minutes (`computeDefaultBucketSize`).
fn compute_bucket_minutes(start: DateTime<Utc>, end: DateTime<Utc>, requested: Option<u64>) -> u64 {
    if let Some(m) = requested.filter(|&v| v > 0) {
        return m.clamp(1, 30 * 1440);
    }
    let span_mins = ((end - start).num_seconds().max(60) as u64) / 60;
    if span_mins <= 60 {
        1
    } else if span_mins <= 360 {
        5
    } else if span_mins <= 1440 {
        15
    } else if span_mins <= 10_080 {
        60
    } else if span_mins <= 43_200 {
        360
    } else {
        1440
    }
}

fn bucket_timezone_opt(body: &Map<String, Value>, bucket_minutes: u64) -> Option<String> {
    if bucket_minutes < 1440 {
        return None;
    }
    let raw = body
        .get("timezone")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    validate_and_canonicalize_timezone(raw).ok()
}

fn bucket_sql_expr(ts_col: &str, bucket_minutes: u64, tz: Option<&str>) -> String {
    if bucket_minutes >= 1440 {
        if let Some(t) = tz {
            let safe_tz = t.replace('\'', "");
            return format!("toStartOfDay({ts_col}, '{safe_tz}')");
        }
    }
    format!("toStartOfInterval({ts_col}, INTERVAL {bucket_minutes} MINUTE)")
}

fn append_common_where(
    stmt: &mut Statement,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
) -> Result<(), AnalyticsApiError> {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(&format!(" AND {} >= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
    stmt.push_sql(&format!(" AND {} <= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
    if sig.has_retention {
        stmt.push_sql(" AND retentionDate >= now()");
    }
    req.service_filter
        .append_to_statement(stmt, sig.resource_col);
    if !req.resource_scopes.is_empty() {
        append_resource_scopes_to_statement(stmt, &req.resource_scopes);
    }
    if let Some(ek) = extract_opt_string_vec(&req.body, "entityKeys").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND hasAny(entityKeys, ");
        stmt.push_text_array_param(&ek, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
        append_attribute_filters(stmt, attrs, validate_attribute_key)?;
    }
    Ok(())
}

/// Appends all Log viewer filter predicates (`severityTexts`, `excludedSeverityTexts`,
/// `bodySearchText`, `traceIds`, `spanIds`, `sessionIds`).
fn append_log_filters(stmt: &mut Statement, body: &Map<String, Value>) {
    if let Some(sevs) = extract_opt_string_vec(body, "severityTexts").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND severityText IN ");
        stmt.push_text_array_param(&sevs, ParamOptions::plain());
    }
    if let Some(ex) =
        extract_opt_string_vec(body, "excludedSeverityTexts").filter(|v| !v.is_empty())
    {
        stmt.push_sql(" AND severityText NOT IN ");
        stmt.push_text_array_param(&ex, ParamOptions::plain());
    }
    if let Some(search) = body
        .get("bodySearchText")
        .or_else(|| body.get("body"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stmt.push_sql(" AND body ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(search)),
            ParamOptions::plain(),
        );
    }
    if let Some(tids) = extract_opt_string_vec(body, "traceIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND traceId IN ");
        stmt.push_text_array_param(&tids, ParamOptions::plain());
    }
    if let Some(sids) = extract_opt_string_vec(body, "spanIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&sids, ParamOptions::plain());
    }
    if let Some(sess) = extract_opt_string_vec(body, "sessionIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND sessionId IN ");
        stmt.push_text_array_param(&sess, ParamOptions::plain());
    }
}

/// Appends all Trace viewer filter predicates (`parseTraceFilterBody`).
fn append_trace_filters(
    stmt: &mut Statement,
    body: &Map<String, Value>,
) -> Result<(), AnalyticsApiError> {
    append_trace_status_filters(stmt, body);

    if let Some(kinds) = extract_opt_string_vec(body, "spanKinds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND kind IN ");
        stmt.push_text_array_param(&kinds, ParamOptions::plain());
    }
    if let Some(ex) = extract_opt_string_vec(body, "excludedSpanKinds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND kind NOT IN ");
        stmt.push_text_array_param(&ex, ParamOptions::plain());
    }
    if let Some(names) = extract_opt_string_vec(body, "spanNames").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&names, ParamOptions::plain());
    }
    if let Some(ex) = extract_opt_string_vec(body, "excludedSpanNames").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND name NOT IN ");
        stmt.push_text_array_param(&ex, ParamOptions::plain());
    }
    if let Some(searches) =
        extract_opt_string_vec(body, "spanNameSearches").filter(|v| !v.is_empty())
    {
        stmt.push_sql(" AND (");
        for (idx, term) in searches.iter().take(10).enumerate() {
            if idx > 0 {
                stmt.push_sql(" OR ");
            }
            stmt.push_sql("name ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(term)),
                ParamOptions::plain(),
            );
        }
        stmt.push_sql(")");
    }
    if let Some(s) = body
        .get("nameSearchText")
        .or_else(|| body.get("spanName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stmt.push_sql(" AND name ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(s)),
            ParamOptions::plain(),
        );
    }
    if let Some(s) = body
        .get("statusMessageSearchText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stmt.push_sql(" AND statusMessage ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(s)),
            ParamOptions::plain(),
        );
    }
    if let Some(msgs) = extract_opt_string_vec(body, "statusMessages").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND statusMessage IN ");
        stmt.push_text_array_param(&msgs, ParamOptions::plain());
    }
    if let Some(tids) = extract_opt_string_vec(body, "traceIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND traceId IN ");
        stmt.push_text_array_param(&tids, ParamOptions::plain());
    }
    if let Some(sids) = extract_opt_string_vec(body, "spanIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&sids, ParamOptions::plain());
    }
    if let Some(has_exc) = body.get("hasException").and_then(Value::as_bool) {
        stmt.push_sql(if has_exc {
            " AND hasException = true"
        } else {
            " AND hasException = false"
        });
    }
    if body.get("rootOnly").and_then(Value::as_bool) == Some(true) {
        stmt.push_sql(" AND isRootSpan = true");
    }
    if body.get("entryOnly").and_then(Value::as_bool) == Some(true) {
        stmt.push_sql(" AND isEntrySpan = true");
    }
    if let Some(min_ns) = json_to_i64(body.get("minDurationNano")) {
        stmt.push_sql(" AND durationUnixNano > ");
        stmt.push_param(ChParamType::Int64, min_ns.to_string());
    }
    if let Some(at_least) = json_to_i64(body.get("atLeastDurationNano")) {
        stmt.push_sql(" AND durationUnixNano >= ");
        stmt.push_param(ChParamType::Int64, at_least.to_string());
    }
    if let Some(max_ns) = json_to_i64(body.get("maxDurationNano")) {
        stmt.push_sql(" AND durationUnixNano < ");
        stmt.push_param(ChParamType::Int64, max_ns.to_string());
    }
    if let Some(at_most) = json_to_i64(body.get("atMostDurationNano")) {
        stmt.push_sql(" AND durationUnixNano <= ");
        stmt.push_param(ChParamType::Int64, at_most.to_string());
    }
    if let Some(exact_ns) = json_to_i64(body.get("exactDurationNano")) {
        stmt.push_sql(" AND durationUnixNano = ");
        stmt.push_param(ChParamType::Int64, exact_ns.to_string());
    }
    if let Some(min_ms) = body
        .get("minimumDurationInMs")
        .and_then(|v| v.as_f64().filter(|f| f.is_finite() && *f > 0.0))
    {
        let min_ns = (min_ms * 1_000_000.0) as i64;
        stmt.push_sql(" AND durationUnixNano >= ");
        stmt.push_param(ChParamType::Int64, min_ns.to_string());
    }
    if let Some(searches) = body.get("attributeSearches").and_then(Value::as_object) {
        for (k, v) in searches {
            let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            validate_attribute_key(k)?;
            stmt.push_sql(" AND ");
            stmt.append(&rows_with_attribute(k));
            stmt.push_sql(" AND attributes[");
            stmt.push_text_param(k, ParamOptions::plain());
            stmt.push_sql("] ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(s)),
                ParamOptions::plain(),
            );
        }
    }
    Ok(())
}

/// Appends all Exception viewer filter predicates (`exceptionTypes`, `excludedExceptionTypes`,
/// `environments`, `excludedEnvironments`, `fingerprints`, `traceIds`, `escaped`, `messageSearchText`).
fn append_exception_filters(stmt: &mut Statement, body: &Map<String, Value>) {
    if let Some(types) = extract_opt_string_vec(body, "exceptionTypes").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND exceptionType IN ");
        stmt.push_text_array_param(&types, ParamOptions::plain());
    }
    if let Some(ex) =
        extract_opt_string_vec(body, "excludedExceptionTypes").filter(|v| !v.is_empty())
    {
        stmt.push_sql(" AND exceptionType NOT IN ");
        stmt.push_text_array_param(&ex, ParamOptions::plain());
    }
    if let Some(envs) = extract_opt_string_vec(body, "environments").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND environment IN ");
        stmt.push_text_array_param(&envs, ParamOptions::plain());
    }
    if let Some(ex) = extract_opt_string_vec(body, "excludedEnvironments").filter(|v| !v.is_empty())
    {
        stmt.push_sql(" AND environment NOT IN ");
        stmt.push_text_array_param(&ex, ParamOptions::plain());
    }
    if let Some(fps) = extract_opt_string_vec(body, "fingerprints").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND fingerprint IN ");
        stmt.push_text_array_param(&fps, ParamOptions::plain());
    }
    if let Some(tids) = extract_opt_string_vec(body, "traceIds").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND traceId IN ");
        stmt.push_text_array_param(&tids, ParamOptions::plain());
    }
    if let Some(escaped) = body
        .get("escaped")
        .or_else(|| body.get("unhandledOnly"))
        .and_then(Value::as_bool)
    {
        stmt.push_sql(if escaped {
            " AND escaped = true"
        } else {
            " AND (escaped = false OR isNull(escaped))"
        });
    }
    if let Some(msg) = body
        .get("messageSearchText")
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        stmt.push_sql(" AND message ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(msg)),
            ParamOptions::plain(),
        );
    }
}

fn append_metric_filters(stmt: &mut Statement, body: &Map<String, Value>) {
    if let Some(names) = extract_opt_string_vec(body, "metricNames").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&names, ParamOptions::plain());
    }
}

fn append_originals_only(stmt: &mut Statement, sig: SignalSpec) {
    if sig.table == SIG_EXCEPTION.table {
        stmt.push_sql(" AND duplicateOf = ''");
    }
}

fn append_signal_filters(
    stmt: &mut Statement,
    sig: SignalSpec,
    body: &Map<String, Value>,
) -> Result<(), AnalyticsApiError> {
    match sig.table {
        "LogItemV3" => append_log_filters(stmt, body),
        "SpanItemV3" => append_trace_filters(stmt, body)?,
        "ExceptionItemV3" => append_exception_filters(stmt, body),
        "MetricItemV3" => append_metric_filters(stmt, body),
        _ => {}
    }
    Ok(())
}

// ============================================================================
// Attributes & Attribute Values (`searchText`, `metricName`, `MutableMetricItem`)
// ============================================================================

async fn run_signal_attributes(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&headers, raw_body, sig, 24).await?;
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql(
            "SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributeKeys, version) AS attributeKeys, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    } else {
        stmt.push_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let attributes: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "attributes": attributes }))).into_response())
}

async fn run_signal_attribute_values(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&headers, raw_body, sig, 24).await?;
    let attr_key = req
        .body
        .get("attributeKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("attributeKey is required".into()))?
        .to_string();
    validate_attribute_key(&attr_key)?;

    let search_text = req
        .body
        .get("searchText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.as_ref().filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(
            "] AS attributeValue FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributes, version) AS attributes, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(") AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != ''");
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND attributes[");
            stmt.push_text_param(&attr_key, ParamOptions::plain());
            stmt.push_sql("] ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(search)),
                ParamOptions::plain(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] AS attributeValue FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(ref mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        stmt.push_sql(" AND ");
        stmt.append(&rows_with_attribute(&attr_key));
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != ''");
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND attributes[");
            stmt.push_text_param(&attr_key, ParamOptions::plain());
            stmt.push_sql("] ILIKE ");
            stmt.push_text_param(
                &format!("%{}%", escape_ilike_pattern(search)),
                ParamOptions::plain(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let mut values: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeValue")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    values.sort();
    values.dedup();
    Ok((StatusCode::OK, Json(json!({ "values": values }))).into_response())
}

// ============================================================================
// Parallel Facets (`timedOutFacets` + `facetSearchText` + Full Signal Filters)
// ============================================================================

async fn run_signal_facets(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_facet_keys: &[&str],
    default_hours: i64,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&headers, raw_body, sig, default_hours).await?;
    let keys: Vec<String> = extract_opt_string_vec(&req.body, "facetKeys")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            default_facet_keys
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        });
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .clamp(1, 500);
    let facet_search_map = req
        .body
        .get("facetSearchText")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let metric_names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    let use_mutable_metrics =
        sig.table == SIG_METRIC.table && all_mutable_metric_names(&metric_names);

    let table_desc = find_ch_table(sig.table);
    let mut compiled_queries: Vec<(String, Statement)> = Vec::new();
    for key in keys.iter().take(20) {
        let search_filter = facet_search_map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_column = table_desc.is_some_and(|t| t.find_column(key).is_some())
            && bare_identifier(key).is_ok();
        if !is_column {
            validate_attribute_key(key)?;
        }

        let mut stmt = Statement::new();
        if use_mutable_metrics {
            if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({key}) AS value, count() AS count FROM ("
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM (");
            }
            stmt.push_sql(
                "SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
                 argMax(time, version) AS time, \
                 argMax(attributes, version) AS attributes, \
                 argMax(attributeKeys, version) AS attributeKeys, \
                 argMax(metricPointType, version) AS metricPointType, \
                 argMax(retentionDate, version) AS retentionDate, \
                 argMax(isDeleted, version) AS isDeleted FROM ",
            );
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".MutableMetricItem WHERE projectId = ");
            stmt.push_param(ChParamType::String, req.project_id.clone());
            stmt.push_sql(" AND name IN ");
            stmt.push_text_array_param(&metric_names, ParamOptions::plain());
            req.service_filter
                .append_to_statement(&mut stmt, "primaryEntityId");
            stmt.push_sql(
                " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
                 ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
            );
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
            stmt.push_sql(" AND time <= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
            if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
                append_attribute_filters(&mut stmt, attrs, validate_attribute_key)?;
            }
            if !is_column {
                stmt.push_sql(" AND mapContains(attributes, ");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql(")");
            }
        } else {
            if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({key}) AS value, count() AS count FROM "
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM ");
            }
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".");
            stmt.push_identifier(sig.table);
            append_common_where(&mut stmt, sig, &req)?;
            append_signal_filters(&mut stmt, sig, &req.body)?;
            append_originals_only(&mut stmt, sig);
            if !is_column {
                stmt.push_sql(" AND ");
                stmt.append(&rows_with_attribute(key));
            }
        }

        if let Some(search) = search_filter {
            let pat = format!("%{}%", escape_ilike_pattern(search));
            if is_column {
                stmt.push_sql(&format!(" AND toString({key}) ILIKE "));
                stmt.push_text_param(&pat, ParamOptions::plain());
            } else {
                stmt.push_sql(" AND attributes[");
                stmt.push_text_param(key, ParamOptions::plain());
                stmt.push_sql("] ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
            }
        }

        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY count DESC LIMIT {limit}"
        ));
        compiled_queries.push((key.clone(), stmt));
    }

    // Run every facet query concurrently so one slow/timed-out key never blocks or fails the rest.
    let mut set: JoinSet<(String, Result<Vec<Value>, ou_db_ch::ClickHouseError>)> = JoinSet::new();
    let settings = QuerySettings::interactive().with_bound_scan_memory(true);
    for (key, stmt) in compiled_queries {
        let client = state.client.clone();
        let s = settings.clone();
        set.spawn(async move {
            let res = client.query_statement_json_values(&stmt, &s).await;
            (key, res)
        });
    }

    let mut results_by_key: HashMap<String, Vec<Value>> = HashMap::new();
    let mut timed_out: Vec<String> = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((key, Ok(rows))) => {
                let formatted: Vec<Value> = rows
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|o| {
                        json!({
                            "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                            "count": json_to_u64(o.get("count")),
                        })
                    })
                    .collect();
                results_by_key.insert(key, formatted);
            }
            Ok((key, Err(_))) => {
                results_by_key.insert(key.clone(), Vec::new());
                timed_out.push(key);
            }
            Err(_) => {}
        }
    }

    let mut facets = Map::new();
    for key in keys.iter().take(20) {
        let arr = results_by_key.remove(key).unwrap_or_default();
        facets.insert(key.clone(), Value::Array(arr));
    }
    timed_out.sort();

    Ok((
        StatusCode::OK,
        Json(json!({
            "facets": facets,
            "timedOutFacets": timed_out,
        })),
    )
        .into_response())
}

// ============================================================================
// Attributes Handlers
// ============================================================================

async fn logs_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_LOG).await
}
async fn logs_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_LOG).await
}
async fn metrics_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_METRIC).await
}
async fn metrics_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_METRIC).await
}
async fn traces_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_TRACE).await
}
async fn traces_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_TRACE).await
}
async fn exceptions_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_EXCEPTION).await
}
async fn exceptions_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_EXCEPTION).await
}
async fn security_events_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_SECURITY).await
}
async fn security_events_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_SECURITY).await
}
async fn profiles_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_PROFILE).await
}

// ============================================================================
// Logs Endpoints
// ============================================================================

async fn logs_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_LOG.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS time, severityText AS severity, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body);
    stmt.push_sql(" GROUP BY time, severity ORDER BY time ASC LIMIT 10000");

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;

    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let sev = o
                .get("severity")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unspecified");
            json!({
                "time": format_bucket_iso(o.get("time")),
                "severity": sev,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    resp.insert("bucketSizeInMinutes".into(), json!(bucket_mins));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

async fn logs_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_facets(st, h, b, SIG_LOG, &["severityText", "primaryEntityId"], 1).await
}

fn push_group_field_expr(
    stmt: &mut Statement,
    table_name: &str,
    field: &str,
) -> Result<(), AnalyticsApiError> {
    let table = find_ch_table(table_name);
    let is_col =
        table.is_some_and(|t| t.find_column(field).is_some()) && bare_identifier(field).is_ok();
    if is_col {
        stmt.push_sql(&format!("toString({field})"));
    } else {
        validate_attribute_key(field)?;
        stmt.push_sql("attributes[");
        stmt.push_text_param(field, ParamOptions::plain());
        stmt.push_sql("]");
    }
    Ok(())
}

async fn logs_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let chart_type = req
        .body
        .get("chartType")
        .and_then(Value::as_str)
        .unwrap_or("timeseries");
    let aggregation = req
        .body
        .get("aggregation")
        .or_else(|| req.body.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("count")
        .to_ascii_lowercase();
    let agg_field = req
        .body
        .get("aggregationField")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let needs_field = matches!(
        aggregation.as_str(),
        "sum" | "avg" | "p50" | "p90" | "p95" | "p99" | "min" | "max"
    );
    if needs_field && agg_field.is_none() && req.body.get("aggregation").is_some() {
        return Err(AnalyticsApiError::BadData(format!(
            "aggregationField is required for {aggregation} aggregation"
        )));
    }
    let group_by = extract_group_by_vec(&req.body);
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 1000);
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);

    let mut agg_stmt = Statement::new();
    match aggregation.as_str() {
        "unique" => {
            if let Some(f) = agg_field {
                agg_stmt.push_sql("uniqExact(");
                push_group_field_expr(&mut agg_stmt, SIG_LOG.table, f)?;
                agg_stmt.push_sql(")");
            } else {
                agg_stmt.push_sql("uniqExact(body)");
            }
        }
        "sum" | "avg" | "min" | "max" | "p50" | "p90" | "p95" | "p99" => {
            let f = agg_field.unwrap_or("severityNumber");
            let fn_name = match aggregation.as_str() {
                "sum" => "sum",
                "avg" => "avg",
                "min" => "min",
                "max" => "max",
                "p50" => "quantile(0.50)",
                "p90" => "quantile(0.90)",
                "p95" => "quantile(0.95)",
                _ => "quantile(0.99)",
            };
            let table = find_ch_table(SIG_LOG.table);
            let is_numeric_col = matches!(
                f,
                "severityNumber"
                    | "durationUnixNano"
                    | "statusCode"
                    | "value"
                    | "count"
                    | "sum"
                    | "min"
                    | "max"
            ) && table.is_some_and(|t| t.find_column(f).is_some())
                && bare_identifier(f).is_ok();
            if is_numeric_col {
                agg_stmt.push_sql(&format!("{fn_name}({f})"));
            } else {
                agg_stmt.push_sql(&format!("{fn_name}(toFloat64OrZero("));
                push_group_field_expr(&mut agg_stmt, SIG_LOG.table, f)?;
                agg_stmt.push_sql("))");
            }
        }
        _ => {
            agg_stmt.push_sql("count()");
        }
    }

    match chart_type {
        "toplist" => {
            let field = group_by
                .first()
                .map(String::as_str)
                .unwrap_or("severityText");
            let mut stmt = Statement::from_sql("SELECT ");
            push_group_field_expr(&mut stmt, SIG_LOG.table, field)?;
            stmt.push_sql(" AS value, ");
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_log_filters(&mut stmt, &req.body);
            stmt.push_sql(&format!(
                " GROUP BY value ORDER BY count DESC LIMIT {limit}"
            ));

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    json!({
                        "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                        "count": json_to_f64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        "table" => {
            let mut stmt = Statement::from_sql("SELECT ");
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count");
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_LOG.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_log_filters(&mut stmt, &req.body);
            if !group_by.is_empty() {
                stmt.push_sql(" GROUP BY ");
                for idx in 0..group_by.len() {
                    if idx > 0 {
                        stmt.push_sql(", ");
                    }
                    stmt.push_sql(&format!("g_{idx}"));
                }
            }
            stmt.push_sql(&format!(" ORDER BY count DESC LIMIT {limit}"));

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "groupValues": gv,
                        "count": json_to_f64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        _ => {
            let bucket_expr = bucket_sql_expr(SIG_LOG.ts_col, bucket_mins, tz.as_deref());
            let mut stmt = Statement::from_sql(format!("SELECT {bucket_expr} AS time, "));
            stmt.append(&agg_stmt);
            stmt.push_sql(" AS count");
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_LOG.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3");
            append_common_where(&mut stmt, SIG_LOG, &req)?;
            append_log_filters(&mut stmt, &req.body);
            stmt.push_sql(" GROUP BY time");
            for idx in 0..group_by.len() {
                stmt.push_sql(&format!(", g_{idx}"));
            }
            stmt.push_sql(" ORDER BY time ASC LIMIT 10000");

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "time": format_bucket_iso(o.get("time")),
                        "count": json_to_f64(o.get("count")),
                        "groupValues": gv,
                    })
                })
                .collect();
            let mut resp = Map::new();
            resp.insert("data".into(), Value::Array(data));
            if let Some(t) = tz {
                resp.insert("bucketTimezone".into(), json!(t));
            }
            Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
        }
    }
}

/// ClickHouse SQL expression clustering a log body by message shape (UUIDs, hex IDs,
/// IPv4, ISO timestamps, long numbers -> placeholders).
const LOG_PATTERN_SQL_EXPR: &str = "substring(\
    replaceRegexpAll(\
      replaceRegexpAll(\
        replaceRegexpAll(\
          replaceRegexpAll(coalesce(body, ''), \
            '[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}', '<UUID>'), \
          '\\\\b\\\\d{1,3}\\\\.\\\\d{1,3}\\\\.\\\\d{1,3}\\\\.\\\\d{1,3}\\\\b', '<IP>'), \
        '\\\\b0x[0-9a-fA-F]+\\\\b|\\\\b[0-9a-fA-F]{12,}\\\\b', '<HEX>'), \
      '\\\\b\\\\d{3,}\\\\b', '<NUM>'), \
    1, 240)";

async fn logs_error_patterns(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_LOG, 24).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200);
    let has_explicit_sev =
        extract_opt_string_vec(&req.body, "severityTexts").is_some_and(|v| !v.is_empty());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {LOG_PATTERN_SQL_EXPR} AS pattern, \
         any(coalesce(body, '')) AS sampleBody, \
         count() AS count, \
         min(time) AS firstSeenAt, \
         max(time) AS lastSeenAt, \
         uniqExact(primaryEntityId) AS resourceCount, \
         groupUniqArray(10)(primaryEntityId) AS resourceIds, \
         groupUniqArray(10)(severityText) AS severities, \
         uniqExactIf(traceId, isNotNull(traceId) AND traceId != '') AS traceCount, \
         groupUniqArrayIf(5)(traceId, isNotNull(traceId) AND traceId != '') AS sampleTraceIds \
         FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body);
    if !has_explicit_sev {
        stmt.push_sql(" AND (severityNumber >= 17 OR lower(severityText) IN ('error', 'fatal', 'err', 'crit', 'critical'))");
    }
    stmt.push_sql(&format!(
        " GROUP BY pattern HAVING pattern != '' ORDER BY count DESC LIMIT {limit}"
    ));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let patterns: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "pattern": o.get("pattern").and_then(Value::as_str).unwrap_or(""),
                "sampleBody": o.get("sampleBody").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "firstSeenAt": format_bucket_iso(o.get("firstSeenAt")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
                "resourceCount": json_to_u64(o.get("resourceCount")),
                "resourceIds": o.get("resourceIds").cloned().unwrap_or_else(|| json!([])),
                "severities": o.get("severities").cloned().unwrap_or_else(|| json!([])),
                "traceCount": json_to_u64(o.get("traceCount")),
                "sampleTraceIds": o.get("sampleTraceIds").cloned().unwrap_or_else(|| json!([])),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "patterns": patterns }))).into_response())
}

async fn logs_error_pattern_correlation(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_LOG, 24).await?;
    let pattern = req
        .body
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("pattern is required".into()))?
        .to_string();
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let db = st.client.database();

    let append_pattern_where = |stmt: &mut Statement| -> Result<(), AnalyticsApiError> {
        append_common_where(stmt, SIG_LOG, &req)?;
        append_log_filters(stmt, &req.body);
        stmt.push_sql(&format!(" AND {LOG_PATTERN_SQL_EXPR} = "));
        stmt.push_text_param(&pattern, ParamOptions::plain());
        Ok(())
    };

    // 1. Timeline
    let mut tl_stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(time, INTERVAL {bucket_mins} MINUTE) AS time, count() AS count FROM "
    ));
    tl_stmt.push_identifier(db);
    tl_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut tl_stmt)?;
    tl_stmt.push_sql(" GROUP BY time ORDER BY time ASC LIMIT 1000");

    // 2. Resources
    let mut res_stmt = Statement::from_sql(
        "SELECT primaryEntityId AS resourceId, coalesce(any(primaryEntityType), '') AS resourceType, \
         count() AS count, max(time) AS lastSeenAt FROM ",
    );
    res_stmt.push_identifier(db);
    res_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut res_stmt)?;
    res_stmt.push_sql(" GROUP BY primaryEntityId ORDER BY count DESC LIMIT 20");

    // 3. Traces
    let mut tr_stmt = Statement::from_sql(
        "SELECT traceId, count() AS count, max(time) AS lastSeenAt, any(primaryEntityId) AS resourceId FROM ",
    );
    tr_stmt.push_identifier(db);
    tr_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut tr_stmt)?;
    tr_stmt.push_sql(
        " AND isNotNull(traceId) AND traceId != '' GROUP BY traceId ORDER BY count DESC LIMIT 20",
    );

    // 4. Samples
    let mut samp_stmt = Statement::from_sql(
        "SELECT _id AS logId, time, coalesce(body, '') AS body, severityText, \
         primaryEntityId AS resourceId, coalesce(traceId, '') AS traceId, \
         coalesce(spanId, '') AS spanId FROM ",
    );
    samp_stmt.push_identifier(db);
    samp_stmt.push_sql(".LogItemV3");
    append_pattern_where(&mut samp_stmt)?;
    samp_stmt.push_sql(" ORDER BY time DESC LIMIT 20");

    // 5. Attributes
    let mut attr_stmt =
        Statement::from_sql("SELECT k AS key, attributes[k] AS value, count() AS count FROM ");
    attr_stmt.push_identifier(db);
    attr_stmt.push_sql(".LogItemV3 ARRAY JOIN attributeKeys AS k");
    append_pattern_where(&mut attr_stmt)?;
    attr_stmt.push_sql(" GROUP BY key, value HAVING value != '' ORDER BY count DESC LIMIT 30");

    // 6. Co-occurring patterns in the same traces/window
    let mut co_stmt = Statement::from_sql(format!(
        "SELECT {LOG_PATTERN_SQL_EXPR} AS pattern, any(coalesce(body, '')) AS sampleBody, count() AS count FROM "
    ));
    co_stmt.push_identifier(db);
    co_stmt.push_sql(".LogItemV3");
    append_common_where(&mut co_stmt, SIG_LOG, &req)?;
    append_log_filters(&mut co_stmt, &req.body);
    co_stmt.push_sql(&format!(
        " AND severityNumber >= 17 AND {LOG_PATTERN_SQL_EXPR} != "
    ));
    co_stmt.push_text_param(&pattern, ParamOptions::plain());
    co_stmt.push_sql(" GROUP BY pattern HAVING pattern != '' ORDER BY count DESC LIMIT 10");

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (tl_r, res_r, tr_r, samp_r, attr_r, co_r) = tokio::try_join!(
        st.client.query_statement_json_values(&tl_stmt, &qs),
        st.client.query_statement_json_values(&res_stmt, &qs),
        st.client.query_statement_json_values(&tr_stmt, &qs),
        st.client.query_statement_json_values(&samp_stmt, &qs),
        st.client.query_statement_json_values(&attr_stmt, &qs),
        st.client.query_statement_json_values(&co_stmt, &qs),
    )?;

    let timeline: Vec<Value> = tl_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| json!({ "time": format_bucket_iso(o.get("time")), "count": json_to_u64(o.get("count")) }))
        .collect();
    let resources: Vec<Value> = res_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
                "resourceType": o.get("resourceType").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
            })
        })
        .collect();
    let traces: Vec<Value> = tr_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "traceId": o.get("traceId").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
                "lastSeenAt": format_bucket_iso(o.get("lastSeenAt")),
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    let samples: Vec<Value> = samp_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "logId": o.get("logId").and_then(Value::as_str).unwrap_or(""),
                "time": format_bucket_iso(o.get("time")),
                "body": o.get("body").and_then(Value::as_str).unwrap_or(""),
                "severityText": o.get("severityText").and_then(Value::as_str).unwrap_or(""),
                "resourceId": o.get("resourceId").and_then(Value::as_str).unwrap_or(""),
                "traceId": o.get("traceId").and_then(Value::as_str).unwrap_or(""),
                "spanId": o.get("spanId").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    let attributes: Vec<Value> = attr_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "key": o.get("key").and_then(Value::as_str).unwrap_or(""),
                "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();
    let co_occurring: Vec<Value> = co_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "pattern": o.get("pattern").and_then(Value::as_str).unwrap_or(""),
                "sampleBody": o.get("sampleBody").and_then(Value::as_str).unwrap_or(""),
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "pattern": pattern,
            "bucketSizeInMinutes": bucket_mins,
            "timeline": timeline,
            "coOccurringPatterns": co_occurring,
            "attributes": attributes,
            "resources": resources,
            "traces": traces,
            "samples": samples,
        })),
    )
        .into_response())
}

async fn logs_export(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10_000)
        .clamp(1, 10_000);
    let format = req
        .body
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("json");

    let mut stmt = Statement::from_sql(
        "SELECT time, primaryEntityId, severityText, severityNumber, body, traceId, spanId, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    append_log_filters(&mut stmt, &req.body);
    stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {limit}"));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::export())
        .await?;

    if format == "csv" {
        let cols = vec![
            "time".into(),
            "primaryEntityId".into(),
            "severityText".into(),
            "severityNumber".into(),
            "body".into(),
            "traceId".into(),
            "spanId".into(),
            "attributes".into(),
        ];
        let csv = rows_to_csv(&cols, &rows);
        return Ok((
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=logs-export.csv",
                ),
            ],
            csv,
        )
            .into_response());
    }

    let payload = serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_string());
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=logs-export.json",
            ),
        ],
        payload,
    )
        .into_response())
}

async fn logs_context(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let log_id = req
        .body
        .get("logId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let entity_id = req
        .body
        .get("primaryEntityId")
        .or_else(|| req.body.get("serviceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let anchor = req
        .body
        .get("time")
        .ok_or_else(|| AnalyticsApiError::BadData("time is required for log context".into()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let count = req
        .body
        .get("count")
        .or_else(|| req.body.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 20) as usize;
    let session_ids = extract_opt_string_vec(&req.body, "sessionIds").unwrap_or_default();

    // Check caller scope allows reading the requested `primaryEntityId`.
    if let Some(ref eid) = entity_id {
        if !req.service_filter.allows(eid) {
            return Ok((StatusCode::OK, Json(json!({ "before": [], "after": [] }))).into_response());
        }
    }

    let mut before: Vec<Value> = Vec::new();
    let mut after: Vec<Value> = Vec::new();
    let windows_mins = [15i64, 120, 1440];

    for win_m in windows_mins {
        let need_before = before.len() < count;
        let need_after = after.len() < count;
        if !need_before && !need_after {
            break;
        }
        let win_start = anchor - ChronoDuration::minutes(win_m);
        let win_end = anchor + ChronoDuration::minutes(win_m);

        let build_stmt = |is_before: bool| -> Statement {
            let mut stmt = Statement::from_sql(
                "SELECT _id, time, timeUnixNano, primaryEntityId, severityText, severityNumber, \
                 body, traceId, spanId, attributes FROM ",
            );
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".LogItemV3 WHERE projectId = ");
            stmt.push_param(ChParamType::String, req.project_id.clone());
            if let Some(ref eid) = entity_id {
                stmt.push_sql(" AND primaryEntityId = ");
                stmt.push_param(ChParamType::String, eid.clone());
            } else {
                req.service_filter
                    .append_to_statement(&mut stmt, "primaryEntityId");
            }
            if let Some(ref lid) = log_id {
                stmt.push_sql(" AND _id != ");
                stmt.push_text_param(lid, ParamOptions::plain());
            }
            if !session_ids.is_empty() {
                stmt.push_sql(" AND sessionId IN ");
                stmt.push_text_array_param(&session_ids, ParamOptions::plain());
            }
            if is_before {
                stmt.push_sql(" AND time >= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_start));
                stmt.push_sql(" AND time <= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
            } else {
                stmt.push_sql(" AND time >= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
                stmt.push_sql(" AND time <= ");
                stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(win_end));
            }
            stmt.push_sql(" AND retentionDate >= now()");
            let order_clause = if is_before {
                format!(" ORDER BY time DESC LIMIT {count}")
            } else {
                format!(" ORDER BY time ASC LIMIT {count}")
            };
            stmt.push_sql(&order_clause);
            stmt
        };

        if need_before {
            before = st
                .client
                .query_statement_json_values(&build_stmt(true), &QuerySettings::interactive())
                .await?;
            before.reverse();
        }
        if need_after {
            after = st
                .client
                .query_statement_json_values(&build_stmt(false), &QuerySettings::interactive())
                .await?;
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "before": before, "after": after })),
    )
        .into_response())
}

/// Translates a OneUptime drop-filter `filterQuery` expression (`severityText = 'DEBUG'`,
/// `body CONTAINS 'health'`, `attributes['k'] = 'v'`, `AND`/`OR`/`NOT`) into a safe
/// parameterized ClickHouse boolean SQL predicate.
fn append_drop_filter_query(
    stmt: &mut Statement,
    filter_query: &str,
) -> Result<(), AnalyticsApiError> {
    let trimmed = filter_query.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    // Split on top-level ` OR ` then ` AND ` (respecting single/double quotes).
    let or_clauses = split_top_level_keyword(trimmed, "OR");
    stmt.push_sql(" AND (");
    for (o_idx, or_clause) in or_clauses.iter().enumerate() {
        if o_idx > 0 {
            stmt.push_sql(" OR ");
        }
        let and_clauses = split_top_level_keyword(or_clause, "AND");
        stmt.push_sql("(");
        for (a_idx, raw_term) in and_clauses.iter().enumerate() {
            if a_idx > 0 {
                stmt.push_sql(" AND ");
            }
            let mut term = raw_term.trim();
            while term.starts_with('(') && term.ends_with(')') {
                term = term[1..term.len() - 1].trim();
            }
            let negated = if let Some(rest) = term
                .strip_prefix("NOT ")
                .or_else(|| term.strip_prefix("not "))
            {
                term = rest.trim();
                true
            } else {
                false
            };
            if negated {
                stmt.push_sql("NOT (");
            }
            append_drop_filter_atom(stmt, term)?;
            if negated {
                stmt.push_sql(")");
            }
        }
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
    Ok(())
}

fn split_top_level_keyword<'a>(input: &'a str, kw: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && i > start && i + kw_bytes.len() < bytes.len() {
            let before_ws = bytes[i - 1].is_ascii_whitespace();
            let after_ws = bytes[i + kw_bytes.len()].is_ascii_whitespace();
            if before_ws && after_ws && bytes[i..i + kw_bytes.len()].eq_ignore_ascii_case(kw_bytes)
            {
                parts.push(input[start..i].trim());
                i += kw_bytes.len();
                start = i;
                continue;
            }
        }
        i += 1;
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn unquote_filter_val(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

fn append_drop_filter_atom(stmt: &mut Statement, atom: &str) -> Result<(), AnalyticsApiError> {
    // Supported operators: `!=`, `=`, `CONTAINS`, `NOT CONTAINS`, `LIKE`, `ILIKE`, `MATCHES`, `:`
    let ops = [
        (" NOT CONTAINS ", "not_contains"),
        (" not contains ", "not_contains"),
        (" CONTAINS ", "contains"),
        (" contains ", "contains"),
        (" ILIKE ", "ilike"),
        (" ilike ", "ilike"),
        (" LIKE ", "like"),
        (" like ", "like"),
        (" MATCHES ", "matches"),
        (" matches ", "matches"),
        ("!=", "neq"),
        ("=", "eq"),
        (":", "eq"),
    ];
    for (sep, kind) in ops {
        if let Some((lhs_raw, rhs_raw)) = atom.split_once(sep) {
            let lhs = lhs_raw.trim();
            let rhs = unquote_filter_val(rhs_raw);
            let col_sql: Option<&'static str> = match lhs {
                "severity" | "severityText" => Some("severityText"),
                "severityNumber" => Some("toString(severityNumber)"),
                "body" | "message" => Some("coalesce(body, '')"),
                "traceId" => Some("coalesce(traceId, '')"),
                "spanId" => Some("coalesce(spanId, '')"),
                "serviceId" | "primaryEntityId" => Some("primaryEntityId"),
                _ => None,
            };
            let attr_key = if col_sql.is_none() {
                if let Some(inner) = lhs
                    .strip_prefix("attributes[")
                    .and_then(|s| s.strip_suffix(']'))
                {
                    Some(unquote_filter_val(inner))
                } else if let Some(rest) = lhs.strip_prefix("attributes.") {
                    Some(rest.to_string())
                } else {
                    Some(lhs.to_string())
                }
            } else {
                None
            };

            let push_lhs = |s: &mut Statement| -> Result<(), AnalyticsApiError> {
                if let Some(c) = col_sql {
                    s.push_sql(c);
                } else if let Some(ref ak) = attr_key {
                    validate_attribute_key(ak)?;
                    s.push_sql("attributes[");
                    s.push_text_param(ak, ParamOptions::plain());
                    s.push_sql("]");
                }
                Ok(())
            };

            match kind {
                "eq" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" = ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "neq" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" != ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "contains" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(
                        &format!("%{}%", escape_ilike_pattern(&rhs)),
                        ParamOptions::plain(),
                    );
                }
                "not_contains" => {
                    stmt.push_sql("NOT (");
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(
                        &format!("%{}%", escape_ilike_pattern(&rhs)),
                        ParamOptions::plain(),
                    );
                    stmt.push_sql(")");
                }
                "ilike" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" ILIKE ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "like" => {
                    push_lhs(stmt)?;
                    stmt.push_sql(" LIKE ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                }
                "matches" => {
                    stmt.push_sql("match(");
                    push_lhs(stmt)?;
                    stmt.push_sql(", ");
                    stmt.push_text_param(&rhs, ParamOptions::plain());
                    stmt.push_sql(")");
                }
                _ => {}
            }
            return Ok(());
        }
    }

    // Bare free-text term matches body.
    stmt.push_sql("coalesce(body, '') ILIKE ");
    stmt.push_text_param(
        &format!("%{}%", escape_ilike_pattern(&unquote_filter_val(atom))),
        ParamOptions::plain(),
    );
    Ok(())
}

async fn logs_drop_filter_estimate(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_LOG, 24).await?;
    let filter_query = req
        .body
        .get("filterQuery")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    let mut total_stmt = Statement::from_sql("SELECT count() AS totalLogs FROM ");
    total_stmt.push_identifier(st.client.database());
    total_stmt.push_sql(".LogItemV3");
    append_common_where(&mut total_stmt, SIG_LOG, &req)?;
    append_log_filters(&mut total_stmt, &req.body);

    let mut match_stmt = Statement::from_sql("SELECT count() AS matchingLogs FROM ");
    match_stmt.push_identifier(st.client.database());
    match_stmt.push_sql(".LogItemV3");
    append_common_where(&mut match_stmt, SIG_LOG, &req)?;
    append_log_filters(&mut match_stmt, &req.body);
    append_drop_filter_query(&mut match_stmt, &filter_query)?;

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (total_rows, match_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&total_stmt, &qs),
        st.client.query_statement_json_values(&match_stmt, &qs),
    )?;
    let total_logs = total_rows
        .first()
        .map(|r| json_to_u64(r.get("totalLogs")))
        .unwrap_or(0);
    let matching_logs = match_rows
        .first()
        .map(|r| json_to_u64(r.get("matchingLogs")))
        .unwrap_or(0);
    let estimated_reduction_percent = if total_logs > 0 {
        (((matching_logs as f64) / (total_logs as f64)) * 10_000.0).round() / 100.0
    } else {
        0.0
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "totalLogs": total_logs,
            "matchingLogs": matching_logs,
            "estimatedReductionPercent": estimated_reduction_percent,
        })),
    )
        .into_response())
}

async fn run_bucketed_monitor_preview(
    st: &AnalyticsApiState,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
    window_secs: i64,
    extra_excluded_fps: &[String],
) -> Result<Response, AnalyticsApiError> {
    let end = Utc::now();
    let start = end - ChronoDuration::seconds(window_secs);
    let bucket_secs = ((window_secs as u64) / 24).clamp(60, 3600);

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval({}, INTERVAL {bucket_secs} SECOND) AS time, count() AS value FROM ",
        sig.ts_col
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(&format!(" AND {} >= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(&format!(" AND {} <= ", sig.ts_col));
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    if sig.has_retention {
        stmt.push_sql(" AND retentionDate >= now()");
    }
    req.service_filter
        .append_to_statement(&mut stmt, sig.resource_col);
    if let Some(ek) = extract_opt_string_vec(&req.body, "entityKeys").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND hasAny(entityKeys, ");
        stmt.push_text_array_param(&ek, ParamOptions::plain());
        stmt.push_sql(")");
    }
    if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
        append_attribute_filters(&mut stmt, attrs, validate_attribute_key)?;
    }
    append_signal_filters(&mut stmt, sig, &req.body)?;
    append_originals_only(&mut stmt, sig);
    if !extra_excluded_fps.is_empty() {
        stmt.push_sql(" AND fingerprint NOT IN ");
        stmt.push_text_array_param(extra_excluded_fps, ParamOptions::plain());
    }
    stmt.push_sql(" GROUP BY time ORDER BY time ASC LIMIT 1000");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "time": format_bucket_iso(o.get("time")),
                "value": json_to_u64(o.get("value")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "buckets": buckets,
            "windowInSeconds": window_secs,
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
        })),
    )
        .into_response())
}

async fn logs_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let window_secs = req
        .body
        .get("lastXSecondsOfLogs")
        .and_then(Value::as_i64)
        .unwrap_or(300)
        .clamp(5, 86_400);
    run_bucketed_monitor_preview(&st, SIG_LOG, &req, window_secs, &[]).await
}

// ============================================================================
// Traces Endpoints
// ============================================================================

/// Parses a trace span status code from either numeric (`0`, `1`, `2`) or string
/// (`"0"`, `"1"`, `"2"`, `"UNSET"`, `"OK"`, `"ERROR"`, `"STATUS_CODE_UNSET"`,
/// `"STATUS_CODE_OK"`, `"STATUS_CODE_ERROR"`, case-insensitive) into ClickHouse's
/// canonical `SpanItemV3.statusCode` integer (`0`, `1`, `2`), matching Node's
/// `TelemetryAPI` trace histogram (#14332).
pub fn parse_trace_status_code(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return matches!(n, 0..=2).then_some(n);
    }
    if let Some(n) = value.as_u64() {
        return (n <= 2).then_some(n as i64);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && (0.0..=2.0).contains(&f) {
            return Some(f as i64);
        }
        return None;
    }
    let s = value.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return matches!(n, 0..=2).then_some(n);
    }
    match s.to_ascii_uppercase().as_str() {
        "UNSET" | "STATUS_CODE_UNSET" => Some(0),
        "OK" | "STATUS_CODE_OK" => Some(1),
        "ERROR" | "STATUS_CODE_ERROR" => Some(2),
        _ => None,
    }
}

fn parse_trace_status_code_list(body: &Map<String, Value>, key: &str) -> Vec<i64> {
    let Some(arr) = body.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(code) = parse_trace_status_code(item) {
            if !out.contains(&code) {
                out.push(code);
            }
        }
    }
    out
}

fn append_trace_status_filters(stmt: &mut Statement, body: &Map<String, Value>) {
    let mut included = parse_trace_status_code_list(body, "statusCodes");
    if included.is_empty() {
        included = parse_trace_status_code_list(body, "spanStatuses");
    }
    if !included.is_empty() {
        stmt.push_sql(" AND statusCode IN (");
        for (idx, code) in included.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_param(ChParamType::Int64, code.to_string());
        }
        stmt.push_sql(")");
    }
    let excluded = parse_trace_status_code_list(body, "excludedStatusCodes");
    if !excluded.is_empty() {
        stmt.push_sql(" AND statusCode NOT IN (");
        for (idx, code) in excluded.iter().enumerate() {
            if idx > 0 {
                stmt.push_sql(", ");
            }
            stmt.push_param(ChParamType::Int64, code.to_string());
        }
        stmt.push_sql(")");
    }
}

fn map_trace_status_series(value: &Value) -> &'static str {
    match parse_trace_status_code(value) {
        Some(1) => "ok",
        Some(2) => "error",
        _ => "unset",
    }
}

async fn traces_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_TRACE.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS time, statusCode AS series, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_filters(&mut stmt, &req.body)?;
    stmt.push_sql(" GROUP BY time, series ORDER BY time ASC LIMIT 10000");

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let series = o
                .get("series")
                .map(map_trace_status_series)
                .unwrap_or("unset");
            json!({
                "time": format_bucket_iso(o.get("time")),
                "series": series,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

async fn traces_health(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let service_id = req
        .body
        .get("serviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    if let Some(ref sid) = service_id {
        if Uuid::parse_str(sid).is_err() {
            return Err(AnalyticsApiError::BadData("Invalid serviceId".into()));
        }
    }

    let end = req.end;
    let start = if end - req.start > ChronoDuration::hours(24) {
        end - ChronoDuration::hours(24)
    } else {
        req.start
    };
    let db = st.client.database();

    // 1. Span health stats (count, distinct traces, orphan spans, single-span traces)
    let mut span_stmt = Statement::from_sql(
        "SELECT count() AS spanCount, uniqExact(traceId) AS traceCount, \
         countIf(isNotNull(parentSpanId) AND parentSpanId != '' AND isRootSpan = false) AS childSpanCount \
         FROM ",
    );
    span_stmt.push_identifier(db);
    span_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    span_stmt.push_param(ChParamType::String, req.project_id.clone());
    span_stmt.push_sql(" AND startTime >= ");
    span_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    span_stmt.push_sql(" AND startTime <= ");
    span_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    span_stmt.push_sql(" AND retentionDate >= now()");
    if let Some(ref sid) = service_id {
        span_stmt.push_sql(" AND primaryEntityId = ");
        span_stmt.push_param(ChParamType::String, sid.clone());
    } else {
        req.service_filter
            .append_to_statement(&mut span_stmt, "primaryEntityId");
    }

    let mut single_stmt = Statement::from_sql(
        "SELECT countIf(cnt = 1) AS singleSpanTraces, count() AS totalTraces FROM (\
         SELECT traceId, count() AS cnt FROM ",
    );
    single_stmt.push_identifier(db);
    single_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    single_stmt.push_param(ChParamType::String, req.project_id.clone());
    single_stmt.push_sql(" AND startTime >= ");
    single_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    single_stmt.push_sql(" AND startTime <= ");
    single_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    single_stmt.push_sql(" AND retentionDate >= now()");
    if let Some(ref sid) = service_id {
        single_stmt.push_sql(" AND primaryEntityId = ");
        single_stmt.push_param(ChParamType::String, sid.clone());
    } else {
        req.service_filter
            .append_to_statement(&mut single_stmt, "primaryEntityId");
    }
    single_stmt.push_sql(" GROUP BY traceId LIMIT 100000)");

    // 2. Log linkage stats
    let mut log_stmt = Statement::from_sql(
        "SELECT count() AS logCount, \
         countIf(isNotNull(traceId) AND traceId != '') AS linkedLogs FROM ",
    );
    log_stmt.push_identifier(db);
    log_stmt.push_sql(".LogItemV3 WHERE projectId = ");
    log_stmt.push_param(ChParamType::String, req.project_id.clone());
    log_stmt.push_sql(" AND time >= ");
    log_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    log_stmt.push_sql(" AND time <= ");
    log_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    log_stmt.push_sql(" AND retentionDate >= now()");
    if let Some(ref sid) = service_id {
        log_stmt.push_sql(" AND primaryEntityId = ");
        log_stmt.push_param(ChParamType::String, sid.clone());
    } else {
        req.service_filter
            .append_to_statement(&mut log_stmt, "primaryEntityId");
    }

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (span_rows, single_rows, log_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&span_stmt, &qs),
        st.client.query_statement_json_values(&single_stmt, &qs),
        st.client.query_statement_json_values(&log_stmt, &qs),
    )?;

    let span_count = span_rows
        .first()
        .map(|r| json_to_u64(r.get("spanCount")))
        .unwrap_or(0);
    let trace_count = span_rows
        .first()
        .map(|r| json_to_u64(r.get("traceCount")))
        .unwrap_or(0);
    let single_traces = single_rows
        .first()
        .map(|r| json_to_u64(r.get("singleSpanTraces")))
        .unwrap_or(0);
    let total_traces_sampled = single_rows
        .first()
        .map(|r| json_to_u64(r.get("totalTraces")))
        .unwrap_or(0);
    let log_count = log_rows
        .first()
        .map(|r| json_to_u64(r.get("logCount")))
        .unwrap_or(0);
    let linked_logs = log_rows
        .first()
        .map(|r| json_to_u64(r.get("linkedLogs")))
        .unwrap_or(0);

    let single_span_trace_share = if total_traces_sampled > 0 {
        Some((((single_traces as f64) / (total_traces_sampled as f64)) * 1000.0).round() / 1000.0)
    } else {
        None
    };
    let logs_linked_share = if log_count > 0 {
        Some((((linked_logs as f64) / (log_count as f64)) * 1000.0).round() / 1000.0)
    } else {
        None
    };

    let mut hints: Vec<&'static str> = Vec::new();
    if single_span_trace_share.is_some_and(|s| s >= 0.8 && trace_count >= 10) {
        hints.push("OneSpanTraces");
    }
    if logs_linked_share.is_some_and(|s| s < 0.1 && log_count >= 10) {
        hints.push("UnlinkedLogs");
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
            "samplePercent": 100,
            "spanCount": span_count,
            "traceCount": trace_count,
            "orphanSpanShare": Value::Null,
            "singleSpanTraceShare": single_span_trace_share,
            "logCount": log_count,
            "logsLinkedShare": logs_linked_share,
            "hints": hints,
        })),
    )
        .into_response())
}

async fn traces_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_facets(
        st,
        h,
        b,
        SIG_TRACE,
        &["primaryEntityId", "statusCode", "kind", "name"],
        1,
    )
    .await
}

async fn traces_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let chart_type = req
        .body
        .get("chartType")
        .and_then(Value::as_str)
        .unwrap_or("timeseries");
    let metric = req
        .body
        .get("metric")
        .or_else(|| req.body.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("count");
    let group_by = extract_group_by_vec(&req.body);
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 1000);
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);

    let metric_expr = match metric {
        "errorCount" => "countIf(statusCode = 2)",
        "avgDuration" | "avg" => "avg(durationUnixNano) / 1e6",
        "minDuration" | "min" => "min(durationUnixNano) / 1e6",
        "maxDuration" | "max" => "max(durationUnixNano) / 1e6",
        "p50Duration" | "p50" => "quantile(0.50)(durationUnixNano) / 1e6",
        "p90Duration" | "p90" => "quantile(0.90)(durationUnixNano) / 1e6",
        "p95Duration" | "p95" => "quantile(0.95)(durationUnixNano) / 1e6",
        "p99Duration" | "p99" => "quantile(0.99)(durationUnixNano) / 1e6",
        _ => "count()",
    };

    match chart_type {
        "toplist" => {
            let field = group_by.first().map(String::as_str).unwrap_or("name");
            let mut stmt = Statement::from_sql("SELECT ");
            push_group_field_expr(&mut stmt, SIG_TRACE.table, field)?;
            stmt.push_sql(&format!(
                " AS value, {metric_expr} AS metricValue, count() AS count FROM "
            ));
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_trace_filters(&mut stmt, &req.body)?;
            stmt.push_sql(&format!(
                " GROUP BY value ORDER BY metricValue DESC LIMIT {limit}"
            ));
            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    json!({
                        "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                        "metricValue": json_to_f64(o.get("metricValue")),
                        "count": json_to_u64(o.get("count")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        "table" => {
            let mut stmt = Statement::from_sql(
                "SELECT count() AS count, countIf(statusCode = 2) AS errorCount, \
                 avg(durationUnixNano) / 1e6 AS avgDurationMs, \
                 quantile(0.50)(durationUnixNano) / 1e6 AS p50DurationMs, \
                 quantile(0.90)(durationUnixNano) / 1e6 AS p90DurationMs, \
                 quantile(0.95)(durationUnixNano) / 1e6 AS p95DurationMs, \
                 quantile(0.99)(durationUnixNano) / 1e6 AS p99DurationMs, \
                 min(durationUnixNano) / 1e6 AS minDurationMs, \
                 max(durationUnixNano) / 1e6 AS maxDurationMs",
            );
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_TRACE.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_trace_filters(&mut stmt, &req.body)?;
            if !group_by.is_empty() {
                stmt.push_sql(" GROUP BY ");
                for idx in 0..group_by.len() {
                    if idx > 0 {
                        stmt.push_sql(", ");
                    }
                    stmt.push_sql(&format!("g_{idx}"));
                }
            }
            let sort_col = match req
                .body
                .get("tableSort")
                .and_then(|s| s.get("column"))
                .and_then(Value::as_str)
            {
                Some("errorCount") => "errorCount",
                Some("avg") => "avgDurationMs",
                Some("p50") => "p50DurationMs",
                Some("p90") => "p90DurationMs",
                Some("p95") => "p95DurationMs",
                Some("p99") => "p99DurationMs",
                Some("min") => "minDurationMs",
                Some("max") => "maxDurationMs",
                Some("group") if !group_by.is_empty() => "g_0",
                _ => "count",
            };
            let sort_dir = match req
                .body
                .get("tableSort")
                .and_then(|s| s.get("direction"))
                .and_then(Value::as_str)
            {
                Some("asc") => "ASC",
                _ => "DESC",
            };
            stmt.push_sql(&format!(" ORDER BY {sort_col} {sort_dir} LIMIT {limit}"));

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "groupValues": gv,
                        "count": json_to_u64(o.get("count")),
                        "errorCount": json_to_u64(o.get("errorCount")),
                        "avgDurationMs": json_to_f64(o.get("avgDurationMs")),
                        "p50DurationMs": json_to_f64(o.get("p50DurationMs")),
                        "p90DurationMs": json_to_f64(o.get("p90DurationMs")),
                        "p95DurationMs": json_to_f64(o.get("p95DurationMs")),
                        "p99DurationMs": json_to_f64(o.get("p99DurationMs")),
                        "minDurationMs": json_to_f64(o.get("minDurationMs")),
                        "maxDurationMs": json_to_f64(o.get("maxDurationMs")),
                    })
                })
                .collect();
            Ok((StatusCode::OK, Json(json!({ "data": data }))).into_response())
        }
        _ => {
            let bucket_expr = bucket_sql_expr(SIG_TRACE.ts_col, bucket_mins, tz.as_deref());
            let mut stmt = Statement::from_sql(format!(
                "SELECT {bucket_expr} AS time, {metric_expr} AS value"
            ));
            for (idx, g) in group_by.iter().enumerate() {
                stmt.push_sql(", ");
                push_group_field_expr(&mut stmt, SIG_TRACE.table, g)?;
                stmt.push_sql(&format!(" AS g_{idx}"));
            }
            stmt.push_sql(" FROM ");
            stmt.push_identifier(st.client.database());
            stmt.push_sql(".SpanItemV3");
            append_common_where(&mut stmt, SIG_TRACE, &req)?;
            append_trace_filters(&mut stmt, &req.body)?;
            stmt.push_sql(" GROUP BY time");
            for idx in 0..group_by.len() {
                stmt.push_sql(&format!(", g_{idx}"));
            }
            stmt.push_sql(" ORDER BY time ASC LIMIT 10000");

            let rows = st
                .client
                .query_statement_json_values(&stmt, &QuerySettings::interactive())
                .await?;
            let data: Vec<Value> = rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let mut gv = Map::new();
                    for (idx, g) in group_by.iter().enumerate() {
                        gv.insert(
                            g.clone(),
                            json!(o
                                .get(&format!("g_{idx}"))
                                .and_then(Value::as_str)
                                .unwrap_or("")),
                        );
                    }
                    json!({
                        "time": format_bucket_iso(o.get("time")),
                        "value": json_to_f64(o.get("value")),
                        "groupValues": gv,
                    })
                })
                .collect();
            let mut resp = Map::new();
            resp.insert("data".into(), Value::Array(data));
            if let Some(t) = tz {
                resp.insert("bucketTimezone".into(), json!(t));
            }
            Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
        }
    }
}

/// The sessions a scope's spans belong to in a window, the spans read and, asked with
/// `countInstalls` (a mobile app's Overview), the installs: one row, from the filters every
/// other trace read takes (Node's `TraceAggregationService.getSessionCount`).
///
/// `uniqIf`, not `uniqExactIf`, as Node counts them: exact while a window holds fewer than
/// 65,536 values and within about a percent beyond, in a fixed amount of memory, where an exact
/// count of a busy app's month would hold every session id at once. An install is read as a
/// crash's occurrence names it (`STORED_APP_INSTALL_SQL`), so the crash-free installs share
/// divides two counts made the same way.
async fn traces_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let count_installs = req.body.get("countInstalls").and_then(Value::as_bool) == Some(true);

    let mut stmt = Statement::from_sql(
        "SELECT uniqIf(sessionId, sessionId != '') AS sessions, count() AS spans",
    );
    if count_installs {
        stmt.push_sql(&format!(
            ", uniqIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installs"
        ));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_filters(&mut stmt, &req.body)?;

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let mut resp = Map::new();
    resp.insert(
        "sessions".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("sessions")))
            .unwrap_or(0)),
    );
    resp.insert(
        "spans".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("spans")))
            .unwrap_or(0)),
    );
    if count_installs {
        resp.insert(
            "installs".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("installs")))
                .unwrap_or(0)),
        );
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

async fn traces_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let window_secs = req
        .body
        .get("lastXSecondsOfSpans")
        .and_then(Value::as_i64)
        .unwrap_or(300)
        .clamp(5, 86_400);
    run_bucketed_monitor_preview(&st, SIG_TRACE, &req, window_secs, &[]).await
}

// ============================================================================
// LLM Observability Endpoints (metric-usage, usage, setup-check)
// ============================================================================

fn llm_metric_dim_expr(dimension: &str) -> Option<&'static str> {
    match dimension {
        "model" => Some("if(attributes['gen_ai.request.model'] != '', attributes['gen_ai.request.model'], attributes['model'])"),
        "provider" => Some("if(attributes['gen_ai.system'] != '', attributes['gen_ai.system'], attributes['gen_ai.provider.name'])"),
        "employee" => Some("if(attributes['user.email'] != '', attributes['user.email'], attributes['user.id'])"),
        "team" => Some("attributes['team']"),
        "service" => Some("primaryEntityId"),
        _ => None,
    }
}

fn llm_span_dim_expr(dimension: &str) -> Option<&'static str> {
    match dimension {
        "model" => Some("coalesce(llmRequestModel, llmResponseModel, '')"),
        "provider" => Some("coalesce(llmSystem, '')"),
        "employee" => Some("coalesce(llmUserEmail, llmUserId, '')"),
        "team" => Some("coalesce(llmTeam, '')"),
        "service" => Some("primaryEntityId"),
        _ => None,
    }
}

async fn llm_metric_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_METRIC, 7 * 24).await?;
    let dimension = req
        .body
        .get("dimension")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dim_expr = llm_metric_dim_expr(dimension);

    let mut stmt = Statement::new();
    if let Some(d) = dim_expr {
        stmt.push_sql(&format!("SELECT {d} AS grp, "));
    } else {
        stmt.push_sql("SELECT '' AS grp, ");
    }
    stmt.push_sql(
        "sumIf(toFloat64(coalesce(value, sum, 0)), \
           (name = 'gen_ai.client.token.usage' AND attributes['gen_ai.token.type'] = 'input') \
           OR name LIKE '%input_tokens%') AS inputTokens, \
         sumIf(toFloat64(coalesce(value, sum, 0)), \
           (name = 'gen_ai.client.token.usage' AND attributes['gen_ai.token.type'] = 'output') \
           OR name LIKE '%output_tokens%') AS outputTokens, \
         sumIf(toFloat64(coalesce(value, sum, 0)), name LIKE '%cost%') AS costUsd, \
         countIf(name LIKE '%cost%') AS costPoints, \
         countIf(name LIKE '%token%') AS tokenPoints FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND (name LIKE 'gen_ai.%' OR name LIKE 'claude_code.%' OR name LIKE 'codex.%' OR name LIKE 'gemini_cli.%' OR name LIKE 'cursor.%' OR name LIKE 'copilot.%')");
    stmt.push_sql(
        " GROUP BY grp ORDER BY (inputTokens + outputTokens) DESC, costUsd DESC LIMIT 201",
    );

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let truncated = rows.len() > 200;
    if truncated {
        rows.truncate(200);
    }

    let mut tot_in = 0.0f64;
    let mut tot_out = 0.0f64;
    let mut tot_cost = 0.0f64;
    let mut any_cost = false;
    let mut any_tokens = false;
    let mut groups = Vec::new();

    for o in rows.iter().filter_map(Value::as_object) {
        let inp = json_to_f64(o.get("inputTokens"));
        let out = json_to_f64(o.get("outputTokens"));
        let cost = json_to_f64(o.get("costUsd"));
        let has_cost = json_to_u64(o.get("costPoints")) > 0;
        let has_tokens = json_to_u64(o.get("tokenPoints")) > 0;
        tot_in += inp;
        tot_out += out;
        tot_cost += cost;
        any_cost |= has_cost;
        any_tokens |= has_tokens;
        if dim_expr.is_some() {
            groups.push(json!({
                "key": o.get("grp").and_then(Value::as_str).unwrap_or(""),
                "inputTokens": inp.round() as u64,
                "outputTokens": out.round() as u64,
                "costUsd": cost,
                "hasCost": has_cost,
                "hasTokens": has_tokens,
            }));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "totals": {
                "inputTokens": tot_in.round() as u64,
                "outputTokens": tot_out.round() as u64,
                "costUsd": tot_cost,
                "hasCost": any_cost,
                "hasTokens": any_tokens,
            },
            "groups": groups,
            "truncated": truncated,
        })),
    )
        .into_response())
}

async fn llm_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_TRACE, 7 * 24).await?;
    let dimension = req
        .body
        .get("dimension")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dim_expr = llm_span_dim_expr(dimension);
    let db = st.client.database();

    let mut grp_stmt = Statement::new();
    if let Some(d) = dim_expr {
        grp_stmt.push_sql(&format!("SELECT {d} AS grp, "));
    } else {
        grp_stmt.push_sql("SELECT '' AS grp, ");
    }
    grp_stmt.push_sql(
        "count() AS calls, countIf(statusCode = 2) AS erroredCalls, \
         sum(llmInputTokens) AS inputTokens, sum(llmOutputTokens) AS outputTokens, \
         sum(llmTotalTokens) AS totalTokens, sum(llmCost) AS costUsd FROM ",
    );
    grp_stmt.push_identifier(db);
    grp_stmt.push_sql(".SpanItemV3");
    append_common_where(&mut grp_stmt, SIG_TRACE, &req)?;
    grp_stmt
        .push_sql(" AND isLlmSpan = true GROUP BY grp ORDER BY costUsd DESC, calls DESC LIMIT 201");

    let mut svc_stmt = Statement::from_sql(
        "SELECT primaryEntityId AS serviceId, count() AS calls, countIf(statusCode = 2) AS erroredCalls, \
         sum(llmInputTokens) AS inputTokens, sum(llmOutputTokens) AS outputTokens, \
         sum(llmTotalTokens) AS totalTokens, sum(llmCost) AS costUsd FROM ",
    );
    svc_stmt.push_identifier(db);
    svc_stmt.push_sql(".SpanItemV3");
    append_common_where(&mut svc_stmt, SIG_TRACE, &req)?;
    svc_stmt.push_sql(" AND isLlmSpan = true GROUP BY primaryEntityId ORDER BY costUsd DESC, calls DESC LIMIT 200");

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (mut grp_rows, svc_rows) = tokio::try_join!(
        st.client.query_statement_json_values(&grp_stmt, &qs),
        st.client.query_statement_json_values(&svc_stmt, &qs),
    )?;
    let truncated = grp_rows.len() > 200;
    if truncated {
        grp_rows.truncate(200);
    }

    let make_fig = |o: &Map<String, Value>| -> (u64, u64, u64, u64, u64, f64) {
        let calls = json_to_u64(o.get("calls"));
        let err = json_to_u64(o.get("erroredCalls"));
        let inp = json_to_u64(o.get("inputTokens"));
        let out = json_to_u64(o.get("outputTokens"));
        let tot = json_to_u64(o.get("totalTokens")).max(inp.saturating_add(out));
        let cost = json_to_f64(o.get("costUsd"));
        (calls, err, inp, out, tot, cost)
    };

    let mut t_calls = 0u64;
    let mut t_err = 0u64;
    let mut t_in = 0u64;
    let mut t_out = 0u64;
    let mut t_tot = 0u64;
    let mut t_cost = 0.0f64;
    let mut groups = Vec::new();

    for o in grp_rows.iter().filter_map(Value::as_object) {
        let (calls, err, inp, out, tot, cost) = make_fig(o);
        t_calls = t_calls.saturating_add(calls);
        t_err = t_err.saturating_add(err);
        t_in = t_in.saturating_add(inp);
        t_out = t_out.saturating_add(out);
        t_tot = t_tot.saturating_add(tot);
        t_cost += cost;
        if dim_expr.is_some() {
            groups.push(json!({
                "key": o.get("grp").and_then(Value::as_str).unwrap_or(""),
                "calls": calls,
                "erroredCalls": err,
                "inputTokens": inp,
                "outputTokens": out,
                "totalTokens": tot,
                "costUsd": cost,
                "tokenSource": if tot > 0 { "calls" } else { "none" },
                "costSource": if cost > 0.0 { "calls" } else { "none" },
            }));
        }
    }

    let services: Vec<Value> = svc_rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let (calls, err, inp, out, tot, cost) = make_fig(o);
            json!({
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "calls": calls,
                "erroredCalls": err,
                "inputTokens": inp,
                "outputTokens": out,
                "totalTokens": tot,
                "costUsd": cost,
                "tokenSource": if tot > 0 { "calls" } else { "none" },
                "costSource": if cost > 0.0 { "calls" } else { "none" },
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "totals": {
                "calls": t_calls,
                "erroredCalls": t_err,
                "inputTokens": t_in,
                "outputTokens": t_out,
                "totalTokens": t_tot,
                "costUsd": t_cost,
                "tokenSource": if t_tot > 0 { "calls" } else { "none" },
                "costSource": if t_cost > 0.0 { "calls" } else { "none" },
            },
            "groups": groups,
            "services": services,
            "metricsLeftOut": false,
            "truncated": truncated,
        })),
    )
        .into_response())
}

async fn llm_setup_check(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_TRACE, 24).await?;
    let now = Utc::now();
    let recent_start = now - ChronoDuration::hours(24);
    let db = st.client.database();

    let mut apps_stmt = Statement::from_sql(
        "SELECT count() AS callsRecently, max(startTime) AS newestCallAt, \
         countIf(llmCallKind = 'answer') AS answersRecently, \
         countIf(llmCallKind = 'answer' AND llmUserMessagePreview != '') AS answersWithContent \
         FROM ",
    );
    apps_stmt.push_identifier(db);
    apps_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    apps_stmt.push_param(ChParamType::String, req.project_id.clone());
    apps_stmt.push_sql(" AND startTime >= ");
    apps_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    apps_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
    req.service_filter
        .append_to_statement(&mut apps_stmt, "primaryEntityId");

    let mut svc_stmt = Statement::from_sql(
        "SELECT primaryEntityId AS serviceId, count() AS calls, max(startTime) AS newestAt FROM ",
    );
    svc_stmt.push_identifier(db);
    svc_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    svc_stmt.push_param(ChParamType::String, req.project_id.clone());
    svc_stmt.push_sql(" AND startTime >= ");
    svc_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    svc_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
    req.service_filter
        .append_to_statement(&mut svc_stmt, "primaryEntityId");
    svc_stmt.push_sql(" GROUP BY primaryEntityId ORDER BY calls DESC LIMIT 50");

    let mut prov_stmt =
        Statement::from_sql("SELECT coalesce(llmSystem, '') AS name, count() AS calls FROM ");
    prov_stmt.push_identifier(db);
    prov_stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    prov_stmt.push_param(ChParamType::String, req.project_id.clone());
    prov_stmt.push_sql(" AND startTime >= ");
    prov_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    prov_stmt.push_sql(" AND retentionDate >= now() AND isLlmSpan = true");
    req.service_filter
        .append_to_statement(&mut prov_stmt, "primaryEntityId");
    prov_stmt.push_sql(" GROUP BY name HAVING name != '' ORDER BY calls DESC LIMIT 50");

    let mut met_stmt = Statement::from_sql(
        "SELECT multiIf(\
           startsWith(name, 'claude_code.'), 'claude-code', \
           startsWith(name, 'codex.'), 'codex', \
           startsWith(name, 'gemini_cli.'), 'gemini-cli', \
           startsWith(name, 'cursor.'), 'cursor', \
           startsWith(name, 'copilot.'), 'copilot', \
           'genai') AS source, count() AS points, max(time) AS newestAt FROM ",
    );
    met_stmt.push_identifier(db);
    met_stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    met_stmt.push_param(ChParamType::String, req.project_id.clone());
    met_stmt.push_sql(" AND time >= ");
    met_stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(recent_start),
    );
    met_stmt.push_sql(
        " AND retentionDate >= now() AND (startsWith(name, 'gen_ai.') OR startsWith(name, 'claude_code.') \
         OR startsWith(name, 'codex.') OR startsWith(name, 'gemini_cli.') \
         OR startsWith(name, 'cursor.') OR startsWith(name, 'copilot.')) \
         GROUP BY source",
    );

    let qs = QuerySettings::interactive().with_bound_scan_memory(true);
    let (apps_r, svc_r, prov_r, met_r) = tokio::try_join!(
        st.client.query_statement_json_values(&apps_stmt, &qs),
        st.client.query_statement_json_values(&svc_stmt, &qs),
        st.client.query_statement_json_values(&prov_stmt, &qs),
        st.client.query_statement_json_values(&met_stmt, &qs),
    )?;

    let a_obj = apps_r.first().and_then(Value::as_object);
    let calls_recently = a_obj.map_or(0, |o| json_to_u64(o.get("callsRecently")));
    let newest_call_at = if calls_recently > 0 {
        a_obj
            .and_then(|o| o.get("newestCallAt"))
            .map(|v| Value::String(format_bucket_iso(Some(v))))
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };

    let services: Vec<Value> = svc_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "calls": json_to_u64(o.get("calls")),
                "newestAt": format_bucket_iso(o.get("newestAt")),
            })
        })
        .collect();
    let providers: Vec<Value> = prov_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "calls": json_to_u64(o.get("calls")),
            })
        })
        .collect();
    let metrics: Vec<Value> = met_r
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "source": o.get("source").and_then(Value::as_str).unwrap_or("genai"),
                "points": json_to_u64(o.get("points")),
                "newestAt": format_bucket_iso(o.get("newestAt")),
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "checkedAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
            "apps": {
                "callsInWindow": Value::Null,
                "callsRecently": calls_recently,
                "newestCallAt": newest_call_at,
                "services": services,
                "providers": providers,
                "answersRecently": a_obj.map_or(0, |o| json_to_u64(o.get("answersRecently"))),
                "answersWithContent": a_obj.map_or(0, |o| json_to_u64(o.get("answersWithContent"))),
                "contentInLogs": Value::Null,
                "uninstrumented": Value::Null,
            },
            "metrics": metrics,
            "connections": [],
        })),
    )
        .into_response())
}

// ============================================================================
// Metrics Endpoints
// ============================================================================

async fn metrics_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_facets(
        st,
        h,
        b,
        SIG_METRIC,
        &["primaryEntityId", "name", "metricPointType"],
        1,
    )
    .await
}

async fn metrics_has_exemplars(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_METRIC).await?;
    let mut names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    names.sort();
    names.dedup();
    names.truncate(200);

    let mut stmt = Statement::from_sql("SELECT DISTINCT name FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND isNotNull(traceId) AND traceId != ''");
    if !names.is_empty() {
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&names, ParamOptions::plain());
    }
    stmt.push_sql(" LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let found: HashSet<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("name")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();

    let mut map = Map::new();
    if names.is_empty() {
        for n in found {
            map.insert(n, Value::Bool(true));
        }
    } else {
        for n in names {
            let has = found.contains(&n);
            map.insert(n, Value::Bool(has));
        }
    }

    Ok((
        StatusCode::OK,
        Json(json!({ "hasExemplars": Value::Object(map) })),
    )
        .into_response())
}

async fn metrics_for_trace(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_METRIC).await?;
    let trace_id = req
        .body
        .get("traceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("traceId is required".into()))?
        .to_string();
    let span_ids = extract_opt_string_vec(&req.body, "spanIds").unwrap_or_default();
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .clamp(1, 1000);

    let mut stmt = Statement::from_sql(
        "SELECT name, time, toFloat64(coalesce(value, sum, 0)) AS value, \
         coalesce(spanId, '') AS spanId, toString(primaryEntityId) AS serviceId, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND traceId = ");
    stmt.push_text_param(&trace_id, ParamOptions::plain());
    if !span_ids.is_empty() {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&span_ids, ParamOptions::plain());
    }
    stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {limit}"));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "name": o.get("name").and_then(Value::as_str).unwrap_or(""),
                "time": format_bucket_iso(o.get("time")),
                "value": json_to_f64(o.get("value")),
                "spanId": o.get("spanId").and_then(Value::as_str).unwrap_or(""),
                "serviceId": o.get("serviceId").and_then(Value::as_str).unwrap_or(""),
                "attributes": o.get("attributes").cloned().unwrap_or_else(|| json!({})),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "items": items }))).into_response())
}

// ============================================================================
// Exceptions Endpoints
// ============================================================================

async fn exceptions_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_EXCEPTION, 24).await?;
    let bucket_mins = compute_bucket_minutes(
        req.start,
        req.end,
        req.body.get("bucketSizeInMinutes").and_then(Value::as_u64),
    );
    let tz = bucket_timezone_opt(&req.body, bucket_mins);
    let bucket_expr = bucket_sql_expr(SIG_EXCEPTION.ts_col, bucket_mins, tz.as_deref());

    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket_expr} AS time, if(coalesce(escaped, false), 'unhandled', 'handled') AS series, count() AS count FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req)?;
    append_exception_filters(&mut stmt, &req.body);
    append_originals_only(&mut stmt, SIG_EXCEPTION);
    stmt.push_sql(" GROUP BY time, series ORDER BY time ASC LIMIT 10000");

    let rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let buckets: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let series = match o.get("series") {
                Some(Value::String(s)) if s == "unhandled" || s == "true" || s == "1" => {
                    "unhandled"
                }
                Some(Value::Bool(true)) => "unhandled",
                _ => "handled",
            };
            json!({
                "time": format_bucket_iso(o.get("time")),
                "series": series,
                "count": json_to_u64(o.get("count")),
            })
        })
        .collect();

    let mut resp = Map::new();
    resp.insert("buckets".into(), Value::Array(buckets));
    if let Some(t) = tz {
        resp.insert("bucketTimezone".into(), json!(t));
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

async fn exceptions_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_facets(
        st,
        h,
        b,
        SIG_EXCEPTION,
        &["primaryEntityId", "exceptionType", "environment"],
        24,
    )
    .await
}

/// The sessions the matching exceptions happened in, the occurrences matched and, asked with
/// `countInstalls`, the installs and the occurrences that name one: one row, through the
/// histogram's filters (Node's `ExceptionAggregationService.getSessionCount`). Counted with
/// `uniqIf`, as `traces_session_count` counts a scope's sessions and installs, so the two counts
/// a crash-free share divides are made the same way. An occurrence's install is the one ingest
/// copies onto it from its span's or log's resource (`STORED_APP_INSTALL_SQL`).
async fn exceptions_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_EXCEPTION, 24).await?;
    let count_installs = req.body.get("countInstalls").and_then(Value::as_bool) == Some(true);

    let mut stmt = Statement::from_sql(
        "SELECT uniqIf(sessionId, sessionId != '') AS sessions, count() AS occurrences",
    );
    if count_installs {
        stmt.push_sql(&format!(
            ", uniqIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installs, \
             countIf({STORED_APP_INSTALL_SQL} != '') AS occurrencesWithInstall"
        ));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req)?;
    append_exception_filters(&mut stmt, &req.body);
    append_originals_only(&mut stmt, SIG_EXCEPTION);

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let mut resp = Map::new();
    resp.insert(
        "sessions".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("sessions")))
            .unwrap_or(0)),
    );
    resp.insert(
        "occurrences".into(),
        json!(rows
            .first()
            .map(|r| json_to_u64(r.get("occurrences")))
            .unwrap_or(0)),
    );
    if count_installs {
        resp.insert(
            "installs".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("installs")))
                .unwrap_or(0)),
        );
        resp.insert(
            "occurrencesWithInstall".into(),
            json!(rows
                .first()
                .map(|r| json_to_u64(r.get("occurrencesWithInstall")))
                .unwrap_or(0)),
        );
    }
    Ok((StatusCode::OK, Json(Value::Object(resp))).into_response())
}

async fn load_excluded_exception_fingerprints(
    state: &AnalyticsApiState,
    project_id: &str,
    body: &Map<String, Value>,
) -> Vec<String> {
    let include_resolved = body
        .get("includeResolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_archived = body
        .get("includeArchived")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if include_resolved && include_archived {
        return Vec::new();
    }
    let Some(pool) = state.pg_pool() else {
        return Vec::new();
    };
    if Uuid::parse_str(project_id).is_err() {
        return Vec::new();
    }
    let sql = match (!include_resolved, !include_archived) {
        (true, true) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isResolved" = true OR "isArchived" = true)
                 AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (true, false) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "isResolved" = true AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (false, true) => {
            r#"SELECT "fingerprint" FROM "TelemetryException"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND "isArchived" = true AND "fingerprint" IS NOT NULL
               ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 1000"#
        }
        (false, false) => return Vec::new(),
    };
    sqlx::query_scalar::<_, String>(sql)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
}

async fn exceptions_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_EXCEPTION, 1).await?;
    let window_secs = req
        .body
        .get("lastXSecondsOfExceptions")
        .and_then(Value::as_i64)
        .unwrap_or(300)
        .clamp(5, 86_400);
    let excluded_fps = load_excluded_exception_fingerprints(&st, &req.project_id, &req.body).await;
    run_bucketed_monitor_preview(&st, SIG_EXCEPTION, &req, window_secs, &excluded_fps).await
}

#[derive(Debug, Default, Deserialize)]
struct PreviewListQuery {
    skip: Option<u64>,
    limit: Option<u32>,
}

async fn exceptions_monitor_preview_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Query(q): Query<PreviewListQuery>,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request_with_default_hours(&h, b, SIG_EXCEPTION, 1).await?;
    let monitor_obj = req
        .body
        .get("exceptionMonitor")
        .and_then(Value::as_object)
        .unwrap_or(&req.body);
    let window_secs = monitor_obj
        .get("lastXSecondsOfExceptions")
        .and_then(Value::as_i64)
        .unwrap_or(3600)
        .clamp(5, 86_400);
    let end = Utc::now();
    let start = end - ChronoDuration::seconds(window_secs);
    let skip = q.skip.unwrap_or(0);
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    let excluded_fps =
        load_excluded_exception_fingerprints(&st, &req.project_id, monitor_obj).await;

    let mut stmt = Statement::from_sql(
        "SELECT _id, createdAt, projectId, primaryEntityId, primaryEntityType, time, \
         exceptionType, message, stackTrace, fingerprint, traceId, spanId, sessionId, \
         escaped, release, environment, parsedFrames, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now() AND duplicateOf = ''");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    append_exception_filters(&mut stmt, monitor_obj);
    if !excluded_fps.is_empty() {
        stmt.push_sql(" AND fingerprint NOT IN ");
        stmt.push_text_array_param(&excluded_fps, ParamOptions::plain());
    }
    stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {} OFFSET {}",
        limit + 1,
        skip
    ));

    let mut rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }
    if let Ok(table) = schema_table("ExceptionItemV3") {
        for row in &mut rows {
            serialize_analytics_row_for_wire(table, row);
        }
    }
    let count = skip
        .saturating_add(rows.len() as u64)
        .saturating_add(u64::from(has_more));

    Ok((
        StatusCode::OK,
        Json(json!({
            "data": rows,
            "count": count,
            "skip": skip,
            "limit": limit,
            "hasMore": has_more,
        })),
    )
        .into_response())
}

// ============================================================================
// Profiles pprof Export (preserved intact)
// ============================================================================

fn parse_i64_field(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .unwrap_or(0)
}

fn parse_timestamp_nanos(obj: &Map<String, Value>, nano_key: &str, dt_key: &str) -> i64 {
    let direct = parse_i64_field(obj, nano_key);
    if direct > 0 {
        return direct;
    }
    obj.get(dt_key)
        .and_then(|v| parse_datetime_value(v).ok())
        .and_then(|dt| dt.timestamp_nanos_opt())
        .unwrap_or(0)
}

fn sanitize_content_disposition_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if cleaned.is_empty() {
        "profile".to_string()
    } else {
        cleaned
    }
}

async fn profiles_get_pprof(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Path(profile_id): Path<String>,
) -> Result<Response, AnalyticsApiError> {
    let profile_id = profile_id.trim().to_string();
    if profile_id.is_empty() {
        return Err(AnalyticsApiError::BadData("profileId is required".into()));
    }
    let req = prepare_signal_request(&h, json!({}), SIG_PROFILE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT profileId, profileType, unit, periodType, period, startTime, endTime, \
         startTimeUnixNano, endTimeUnixNano, durationNano FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id.clone());
    stmt.push_sql(" AND profileId = ");
    stmt.push_param(ChParamType::String, profile_id.clone());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" LIMIT 1");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let Some(profile_row) = rows.into_iter().next() else {
        return Err(AnalyticsApiError::BadData("Profile not found".into()));
    };
    let Some(profile_obj) = profile_row.as_object() else {
        return Err(AnalyticsApiError::BadData("Profile not found".into()));
    };

    let sample_req = prepare_signal_request(&h, json!({}), SIG_PROFILE_SAMPLE).await?;
    let mut sample_stmt =
        Statement::from_sql("SELECT projectId, stacktrace, stacktraceHash, value, labels FROM ");
    sample_stmt.push_identifier(st.client.database());
    sample_stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
    sample_stmt.push_param(ChParamType::String, req.project_id.clone());
    sample_stmt.push_sql(" AND profileId = ");
    sample_stmt.push_param(ChParamType::String, profile_id.clone());
    sample_stmt.push_sql(" AND retentionDate >= now()");
    sample_req
        .service_filter
        .append_to_statement(&mut sample_stmt, "primaryEntityId");
    sample_stmt.push_sql(" LIMIT 100000");

    let mut sample_rows = st
        .client
        .query_statement_json_values(&sample_stmt, &QuerySettings::interactive())
        .await?;
    hydrate_profile_sample_rows(&st.client, Some(&req.project_id), &mut sample_rows).await;

    let samples: Vec<PprofSample> = sample_rows
        .into_iter()
        .filter_map(|row| {
            let obj = row.as_object()?;
            let stacktrace: Vec<String> = obj
                .get("stacktrace")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let value = parse_i64_field(obj, "value");
            let labels = obj
                .get("labels")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            Some(PprofSample {
                stacktrace,
                value,
                labels,
            })
        })
        .collect();

    let resolved_id = profile_obj
        .get("profileId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile_id)
        .to_string();
    let profile_type = profile_obj
        .get("profileType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("cpu")
        .to_string();
    let unit = profile_obj
        .get("unit")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("nanoseconds")
        .to_string();
    let period_type = profile_obj
        .get("periodType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&profile_type)
        .to_string();

    let pprof = PprofProfile {
        profile_id: resolved_id.clone(),
        profile_type,
        unit,
        period_type,
        period: parse_i64_field(profile_obj, "period"),
        start_time_nanos: parse_timestamp_nanos(profile_obj, "startTimeUnixNano", "startTime"),
        end_time_nanos: parse_timestamp_nanos(profile_obj, "endTimeUnixNano", "endTime"),
        duration_nanos: parse_i64_field(profile_obj, "durationNano"),
        samples,
    };

    let compressed = encode_and_compress_pprof(&pprof)
        .map_err(|e| AnalyticsApiError::Internal(format!("pprof encoding failed: {e}")))?;
    let safe_id = sanitize_content_disposition_token(&resolved_id);
    let disposition = format!("attachment; filename=profile-{safe_id}.pb.gz");
    let content_len = compressed.len().to_string();

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-protobuf".to_string()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CONTENT_LENGTH, content_len),
        ],
        compressed,
    )
        .into_response())
}
