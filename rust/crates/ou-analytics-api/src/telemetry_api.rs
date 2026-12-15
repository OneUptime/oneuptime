//! The `TelemetryAPI` routes under `/telemetry/*` and `/network-traffic/*`,
//! with tenant/RBAC/`@OwnedThrough` scoping, `AttributeFilterStatement`,
//! `AttributeKeyPrefilter`, and parameterized ClickHouse SQL execution.
//!
//! This is a partial port of Node's `TelemetryAPI.ts`. The paths are Node's,
//! and so are the refusals of a caller who names no project or lacks the
//! signal's permissions. Most handlers' request fields and answers are
//! simplified stand-ins, not Node's. For example:
//! - `/telemetry/traces/analytics` reads `aggregationType` where Node reads
//!   `chartType` and `metric`;
//! - `/telemetry/rum/product-analytics/breakdown` reads `by` where Node
//!   reads `dimension`;
//! - `/telemetry/logs/context` reads no `logId` or `primaryEntityId`;
//! - `/telemetry/logs/export` answers its own columns, and does not stream.
//!
//! The RUM product-analytics handlers count a `personKey` column that
//! `RumProductAnalyticsEventV1` does not have (it has `visitorId` and
//! `identifiedUserKey`). Porting each handler is follow-up work.

use crate::base_api::{rows_to_csv, schema_table};
use crate::caller::RequestCaller;
use crate::pprof::{
    encode_and_compress_pprof, hydrate_profile_sample_rows, PprofProfile, PprofSample,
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
    exceptions_hashed_address_search, logs_hashed_address_search, rum_replay_for_exception,
    rum_replay_target, rum_replay_views, traces_hashed_address_search,
};
use crate::source_maps::resolve_stack_trace_handler;
use crate::{attach_request_id, AnalyticsApiError, AnalyticsApiState};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{
    append_attribute_filters, bare_identifier, escape_ilike_pattern, format_clickhouse_datetime,
    parse_datetime_value, rows_with_attribute, ChParamType, ParamOptions, QuerySettings, Statement,
};
use ou_schema_ir::find_ch_table;
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use std::sync::Arc;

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
const SIG_RUM_SESSION: SignalSpec = SignalSpec {
    table: "RumSessionV1",
    ts_col: "startTime",
    resource_col: "primaryEntityId",
    has_retention: true,
};
const SIG_RUM_PA_EVENT: SignalSpec = SignalSpec {
    table: "RumProductAnalyticsEventV1",
    ts_col: "time",
    resource_col: "rumApplicationId",
    has_retention: false,
};
const SIG_NETFLOW: SignalSpec = SignalSpec {
    table: "NetworkFlowV1",
    ts_col: "flowStartAt",
    resource_col: "networkDeviceId",
    has_retention: false,
};
const SIG_NET_USAGE: SignalSpec = SignalSpec {
    table: "NetworkTrafficUsageV1",
    ts_col: "windowStartAt",
    resource_col: "networkDeviceId",
    has_retention: false,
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
        .route("/network-traffic/summary", post(network_traffic_summary))
        .route(
            "/network-traffic/find-address",
            post(network_traffic_find_address),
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
// Shared Scoping, Filtering & SQL Building Helpers
// ============================================================================

struct ScopedSignalRequest {
    project_id: String,
    service_filter: TelemetryServiceFilter,
    resource_scopes: Vec<Value>,
    body: Map<String, Value>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

async fn prepare_signal_request(
    headers: &RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<ScopedSignalRequest, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(headers, Some(&raw_body), sig.table, "Invalid Project ID").await?;

    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested = extract_opt_string_vec(&body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&body, "rumApplicationIds"))
        .or_else(|| extract_opt_string_vec(&body, "networkDeviceIds"));
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let resource_scopes = if matches!(sig.table, "LogItemV3" | "SpanItemV3")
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
        .unwrap_or_else(|| end - ChronoDuration::hours(1));

    Ok(ScopedSignalRequest {
        project_id,
        service_filter,
        resource_scopes,
        body,
        start,
        end,
    })
}

/// The project a read of `table`'s signal names, and what of it the caller
/// may read, refused as Node refuses a read on its guarded routes (telemetry,
/// Prometheus and Loki).
///
/// The route guard asks the anonymous who they are (401, in the
/// authorization), lets a master admin through and tells anyone else that the
/// route needs a project (422), then refuses a caller who may not read the
/// signal. The handler then refuses a master admin whose request names no
/// project with `no_project` (400).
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

/// Like [`authorize_guarded_read`], also returning the resolved [`CallerContext`]
/// for handlers that inspect additional permissions or PostgreSQL label grants.
pub(crate) async fn authorize_guarded_caller(
    headers: &RequestCaller,
    body: Option<&Value>,
    table: &str,
    no_project: &str,
) -> Result<(CallerContext, String, TelemetryReadScope), AnalyticsApiError> {
    let table = schema_table(table)?;
    let caller = headers.caller_for(body, table, OperationKind::Read).await?;
    // The guard asks the anonymous who they are first (`UserMiddleware.requireUserAuthentication`).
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

/// The guard's refusal of the anonymous (`UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// A read the caller may not make, refused in the words of Node's telemetry
/// route guard (`UserMiddleware.requirePermission`): "You do not have
/// permission to access this project." to a caller holding nothing on it,
/// and the guard's refusal to one holding none of the signal's permissions.
/// Once the guard knows who is asking and of which project, a read is
/// refused for nothing but the caller's permissions.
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

/// The count `key` of the first row ClickHouse answers, 0 when there is none.
/// ClickHouse quotes a 64-bit integer in JSON, so a count is read from a
/// string of digits as from a number.
fn read_count(rows: &[Value], key: &str) -> u64 {
    let value = rows.first().and_then(|row| row.get(key));
    value.map_or(0, |v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0)
    })
}

fn extract_opt_string_vec(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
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

fn validate_attribute_key(key: &str) -> Result<(), ou_db_ch::ClickHouseError> {
    if key.is_empty() || key.len() > 256 || key.contains('\0') {
        return Err(ou_db_ch::ClickHouseError::BadQuery(format!(
            "Invalid attribute key: {key:?}"
        )));
    }
    Ok(())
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
    if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
        append_attribute_filters(stmt, attrs, validate_attribute_key)?;
    }
    Ok(())
}

/// One crash, counted once: a chart, a facet, a count or a list of exception
/// occurrences reads those that repeat none, as Node's
/// `ExceptionAggregationService` and `ExceptionInstanceService` read them
/// (`EXCEPTION_ORIGINALS_SQL`). The attribute keys and values read every
/// occurrence, as Node's `TelemetryAttributeService` does.
fn append_originals_only(stmt: &mut Statement, sig: SignalSpec) {
    if sig.table == SIG_EXCEPTION.table {
        stmt.push_sql(" AND duplicateOf = ''");
    }
}

fn compute_bucket_secs(start: DateTime<Utc>, end: DateTime<Utc>, requested: Option<u64>) -> u64 {
    if let Some(s) = requested.filter(|&v| v > 0) {
        return s.clamp(1, 30 * 86_400);
    }
    let span = (end - start).num_seconds().max(60) as u64;
    (span / 60).clamp(60, 86_400)
}

async fn run_signal_attributes(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let mut stmt =
        Statement::from_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");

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
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let attr_key = req
        .body
        .get("attributeKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("attributeKey is required".into()))?
        .to_string();
    validate_attribute_key(&attr_key)?;

    let mut stmt = Statement::from_sql("SELECT DISTINCT attributes[");
    stmt.push_text_param(&attr_key, ParamOptions::plain());
    stmt.push_sql("] AS attributeValue FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    stmt.push_sql(" AND ");
    stmt.append(&rows_with_attribute(&attr_key));
    stmt.push_sql(" LIMIT 500");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let values: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeValue")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "values": values }))).into_response())
}

async fn run_signal_histogram(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    group_col: Option<&str>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let bucket_secs = compute_bucket_secs(
        req.start,
        req.end,
        req.body
            .get("bucketSizeInMinutes")
            .and_then(Value::as_u64)
            .map(|m| m * 60),
    );
    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval({}, INTERVAL {bucket_secs} SECOND) AS bucket, count() AS count",
        sig.ts_col
    ));
    if let Some(gc) = group_col {
        stmt.push_sql(&format!(", {gc} AS series"));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    append_originals_only(&mut stmt, sig);
    if group_col.is_some() {
        stmt.push_sql(" GROUP BY bucket, series ORDER BY bucket ASC LIMIT 10000");
    } else {
        stmt.push_sql(" GROUP BY bucket ORDER BY bucket ASC LIMIT 10000");
    }

    let rows = state
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "buckets": rows, "bucketSizeInSeconds": bucket_secs })),
    )
        .into_response())
}

async fn run_signal_facets(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_facet_keys: &[&str],
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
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
        .unwrap_or(20)
        .clamp(1, 200);

    let mut facets = Map::new();
    for key in keys.iter().take(10) {
        let mut stmt = Statement::new();
        let table = find_ch_table(sig.table);
        let is_column =
            table.is_some_and(|t| t.find_column(key).is_some()) && bare_identifier(key).is_ok();
        if is_column {
            stmt.push_sql(&format!(
                "SELECT toString({key}) AS value, count() AS count FROM "
            ));
        } else {
            validate_attribute_key(key)?;
            stmt.push_sql("SELECT attributes[");
            stmt.push_text_param(key, ParamOptions::plain());
            stmt.push_sql("] AS value, count() AS count FROM ");
        }
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        append_originals_only(&mut stmt, sig);
        if !is_column {
            stmt.push_sql(" AND ");
            stmt.append(&rows_with_attribute(key));
        }
        stmt.push_sql(&format!(
            " GROUP BY value ORDER BY count DESC LIMIT {limit}"
        ));

        let rows = state
            .client
            .query_statement_json_values(
                &stmt,
                &QuerySettings::interactive().with_bound_scan_memory(true),
            )
            .await?;
        facets.insert(key.clone(), Value::Array(rows));
    }
    Ok((StatusCode::OK, Json(json!({ "facets": facets }))).into_response())
}

async fn run_signal_analytics(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_metric_col: &str,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let agg_fn = match req
        .body
        .get("aggregationType")
        .and_then(Value::as_str)
        .unwrap_or("count")
        .to_lowercase()
        .as_str()
    {
        "sum" => format!("sum({default_metric_col})"),
        "avg" => format!("avg({default_metric_col})"),
        "min" => format!("min({default_metric_col})"),
        "max" => format!("max({default_metric_col})"),
        "p95" => format!("quantile(0.95)({default_metric_col})"),
        "p99" => format!("quantile(0.99)({default_metric_col})"),
        _ => "count()".to_string(),
    };
    let bucket_secs = compute_bucket_secs(
        req.start,
        req.end,
        req.body.get("stepSeconds").and_then(Value::as_u64),
    );
    let group_by_col = req
        .body
        .get("groupBy")
        .and_then(Value::as_str)
        .and_then(|c| bare_identifier(c).ok())
        .filter(|c| find_ch_table(sig.table).is_some_and(|t| t.find_column(c).is_some()));

    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval({}, INTERVAL {bucket_secs} SECOND) AS timestamp, {agg_fn} AS value",
        sig.ts_col
    ));
    if let Some(gb) = group_by_col {
        stmt.push_sql(&format!(", {gb} AS groupKey"));
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    if group_by_col.is_some() {
        stmt.push_sql(" GROUP BY timestamp, groupKey ORDER BY timestamp ASC LIMIT 10000");
    } else {
        stmt.push_sql(" GROUP BY timestamp ORDER BY timestamp ASC LIMIT 10000");
    }

    let rows = state
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "data": rows, "bucketSizeInSeconds": bucket_secs })),
    )
        .into_response())
}

async fn run_monitor_preview(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let mut stmt = Statement::from_sql("SELECT count() AS count FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    append_originals_only(&mut stmt, sig);

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let count = read_count(&rows, "count");
    Ok((
        StatusCode::OK,
        Json(json!({ "count": count, "matched": count > 0 })),
    )
        .into_response())
}

async fn run_session_count(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&headers, raw_body, sig).await?;
    let mut stmt =
        Statement::from_sql("SELECT uniqExact(attributes['session.id']) AS sessionCount FROM ");
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(sig.table);
    append_common_where(&mut stmt, sig, &req)?;
    append_originals_only(&mut stmt, sig);
    stmt.push_sql(" AND ");
    stmt.append(&rows_with_attribute("session.id"));

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let session_count = read_count(&rows, "sessionCount");
    Ok((
        StatusCode::OK,
        Json(json!({ "sessionCount": session_count })),
    )
        .into_response())
}

// ============================================================================
// Attributes & Hashed Address Handlers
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
    run_signal_histogram(st, h, b, SIG_LOG, Some("severityText")).await
}

async fn logs_facets(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_facets(st, h, b, SIG_LOG, &["severityText", "primaryEntityId"]).await
}

async fn logs_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_analytics(st, h, b, SIG_LOG, "severityNumber").await
}

async fn logs_error_patterns(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let mut stmt = Statement::from_sql(
        "SELECT substring(coalesce(body, ''), 1, 160) AS pattern, count() AS count, min(time) AS firstSeen, max(time) AS lastSeen FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    stmt.push_sql(" AND severityNumber >= 17 GROUP BY pattern ORDER BY count DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "patterns": rows }))).into_response())
}

async fn logs_error_pattern_correlation(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let pattern = req
        .body
        .get("pattern")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut stmt = Statement::from_sql("SELECT primaryEntityId, count() AS count FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    if !pattern.is_empty() {
        stmt.push_sql(" AND body ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(&pattern)),
            ParamOptions::plain(),
        );
    }
    stmt.push_sql(" GROUP BY primaryEntityId ORDER BY count DESC LIMIT 50");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "correlations": rows }))).into_response())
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
        .unwrap_or(1000)
        .clamp(1, 50_000);
    let format = req
        .body
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("json");
    let mut stmt = Statement::from_sql(
        "SELECT _id, time, severityText, body, traceId, spanId, primaryEntityId FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {limit}"));
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::export())
        .await?;
    // The port's own export (see the module doc). Its format is read in any
    // case, and its cells are defused as the list export's are, where Node's
    // streaming export compares the format exactly and only quotes cells.
    if format.eq_ignore_ascii_case("csv") {
        let cols = vec![
            "_id".into(),
            "time".into(),
            "severityText".into(),
            "body".into(),
            "traceId".into(),
            "spanId".into(),
            "primaryEntityId".into(),
        ];
        let csv = rows_to_csv(&cols, &rows);
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            csv,
        )
            .into_response());
    }
    Ok((StatusCode::OK, Json(json!({ "logs": rows }))).into_response())
}

async fn logs_context(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let anchor = req
        .body
        .get("time")
        .ok_or_else(|| AnalyticsApiError::BadData("time is required for log context".into()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 200);

    let mut before_stmt =
        Statement::from_sql("SELECT _id, time, severityText, body, primaryEntityId FROM ");
    before_stmt.push_identifier(st.client.database());
    before_stmt.push_sql(".LogItemV3 WHERE projectId = ");
    before_stmt.push_param(ChParamType::String, req.project_id.clone());
    before_stmt.push_sql(" AND time < ");
    before_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
    before_stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut before_stmt, "primaryEntityId");
    before_stmt.push_sql(&format!(" ORDER BY time DESC LIMIT {limit}"));

    let mut after_stmt =
        Statement::from_sql("SELECT _id, time, severityText, body, primaryEntityId FROM ");
    after_stmt.push_identifier(st.client.database());
    after_stmt.push_sql(".LogItemV3 WHERE projectId = ");
    after_stmt.push_param(ChParamType::String, req.project_id);
    after_stmt.push_sql(" AND time > ");
    after_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(anchor));
    after_stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut after_stmt, "primaryEntityId");
    after_stmt.push_sql(&format!(" ORDER BY time ASC LIMIT {limit}"));

    let before = st
        .client
        .query_statement_json_values(&before_stmt, &QuerySettings::interactive())
        .await?;
    let after = st
        .client
        .query_statement_json_values(&after_stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "before": before, "after": after })),
    )
        .into_response())
}

async fn logs_drop_filter_estimate(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_LOG).await?;
    let mut stmt = Statement::from_sql(
        "SELECT count() AS matchedCount, sum(length(coalesce(body, ''))) AS matchedBytes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".LogItemV3");
    append_common_where(&mut stmt, SIG_LOG, &req)?;
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let row = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "matchedCount": 0, "matchedBytes": 0 }));
    Ok((StatusCode::OK, Json(row)).into_response())
}

async fn logs_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_monitor_preview(st, h, b, SIG_LOG).await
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
    let included = parse_trace_status_code_list(body, "statusCodes");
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
    let bucket_secs = compute_bucket_secs(
        req.start,
        req.end,
        req.body
            .get("bucketSizeInMinutes")
            .and_then(Value::as_u64)
            .map(|m| m * 60),
    );
    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval({}, INTERVAL {bucket_secs} SECOND) AS bucket, count() AS count, statusCode AS series FROM ",
        SIG_TRACE.ts_col
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".");
    stmt.push_identifier(SIG_TRACE.table);
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_status_filters(&mut stmt, &req.body);
    stmt.push_sql(" GROUP BY bucket, series ORDER BY bucket ASC LIMIT 10000");

    let mut rows = st
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    for row in &mut rows {
        if let Some(obj) = row.as_object_mut() {
            if let Some(raw_series) = obj.get("series") {
                let series_str = map_trace_status_series(raw_series);
                obj.insert("series".to_string(), Value::String(series_str.to_string()));
            }
        }
    }
    Ok((
        StatusCode::OK,
        Json(json!({ "buckets": rows, "bucketSizeInSeconds": bucket_secs })),
    )
        .into_response())
}

async fn traces_health(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT count() AS totalSpans, countIf(statusCode = 2) AS errorSpans, \
        avg(durationUnixNano) AS avgDurationNs, quantile(0.95)(durationUnixNano) AS p95DurationNs, \
        quantile(0.99)(durationUnixNano) AS p99DurationNs FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    append_trace_status_filters(&mut stmt, &req.body);
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let health = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "totalSpans": 0, "errorSpans": 0 }));
    Ok((StatusCode::OK, Json(health)).into_response())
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
        &["name", "statusCode", "kind", "primaryEntityId"],
    )
    .await
}

async fn traces_analytics(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_analytics(st, h, b, SIG_TRACE, "durationUnixNano").await
}

async fn traces_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_session_count(st, h, b, SIG_TRACE).await
}

async fn traces_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_monitor_preview(st, h, b, SIG_TRACE).await
}

// ============================================================================
// LLM Observability Endpoints
// ============================================================================

async fn llm_conversations(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 100);
    let mut stmt = Statement::from_sql(
        "SELECT coalesce(nullIf(attributes['gen_ai.conversation.id'], ''), traceId) AS conversationId, \
        count() AS callCount, min(startTime) AS firstCallAt, max(startTime) AS lastCallAt, \
        sum(durationUnixNano) AS totalDurationNs FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    stmt.push_sql(&format!(" AND mapContains(attributes, 'gen_ai.system') GROUP BY conversationId ORDER BY lastCallAt DESC LIMIT {limit}"));
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "conversations": rows, "count": rows.len() })),
    )
        .into_response())
}

async fn llm_conversation(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let conv_id = req
        .body
        .get("conversationId")
        .or_else(|| req.body.get("value"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("conversationId is required".into()))?
        .to_string();

    let mut stmt = Statement::from_sql(
        "SELECT _id, traceId, spanId, name, startTime, durationUnixNano, attributes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    stmt.push_sql(" AND (attributes['gen_ai.conversation.id'] = ");
    stmt.push_text_param(&conv_id, ParamOptions::plain());
    stmt.push_sql(" OR traceId = ");
    stmt.push_text_param(&conv_id, ParamOptions::plain());
    stmt.push_sql(") ORDER BY startTime ASC LIMIT 500");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "conversationId": conv_id, "calls": rows })),
    )
        .into_response())
}

async fn llm_answer_stats(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT count() AS totalAnswers, countIf(statusCode = 2) AS problemAnswers FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    stmt.push_sql(" AND mapContains(attributes, 'gen_ai.system')");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let stats = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "totalAnswers": 0, "problemAnswers": 0 }));
    Ok((StatusCode::OK, Json(stats)).into_response())
}

async fn llm_metric_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_METRIC).await?;
    let mut stmt = Statement::from_sql(
        "SELECT name, sum(coalesce(value, 0)) AS totalValue, count() AS pointCount FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND name LIKE 'gen_ai.%' GROUP BY name ORDER BY totalValue DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "usage": rows }))).into_response())
}

async fn llm_usage(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT attributes['gen_ai.request.model'] AS model, count() AS calls, \
        sum(toInt64OrZero(attributes['gen_ai.usage.input_tokens'])) AS inputTokens, \
        sum(toInt64OrZero(attributes['gen_ai.usage.output_tokens'])) AS outputTokens FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    stmt.push_sql(" AND mapContains(attributes, 'gen_ai.system') GROUP BY model ORDER BY calls DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "models": rows }))).into_response())
}

async fn llm_setup_check(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_TRACE).await?;
    let mut stmt = Statement::from_sql("SELECT count() AS spanCount FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".SpanItemV3");
    append_common_where(&mut stmt, SIG_TRACE, &req)?;
    stmt.push_sql(" AND mapContains(attributes, 'gen_ai.system') LIMIT 1");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let count = read_count(&rows, "spanCount");
    Ok((
        StatusCode::OK,
        Json(json!({ "hasData": count > 0, "spanCount": count })),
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
        &["name", "metricPointType", "primaryEntityId"],
    )
    .await
}

async fn metrics_has_exemplars(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_METRIC).await?;
    let mut stmt = Statement::from_sql("SELECT 1 AS hasExemplars FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND mapContains(attributes, 'trace_id') LIMIT 1");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::for_exists())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "hasExemplars": !rows.is_empty() })),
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
    let mut stmt = Statement::from_sql("SELECT name, time, value, attributes FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".MetricItemV3");
    append_common_where(&mut stmt, SIG_METRIC, &req)?;
    stmt.push_sql(" AND attributes['trace_id'] = ");
    stmt.push_text_param(&trace_id, ParamOptions::plain());
    stmt.push_sql(" ORDER BY time ASC LIMIT 500");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "metrics": rows }))).into_response())
}

// ============================================================================
// Exceptions Endpoints
// ============================================================================

async fn exceptions_histogram(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_histogram(st, h, b, SIG_EXCEPTION, Some("exceptionType")).await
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
        &["exceptionType", "fingerprint", "primaryEntityId"],
    )
    .await
}

async fn exceptions_session_count(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_session_count(st, h, b, SIG_EXCEPTION).await
}

async fn exceptions_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_monitor_preview(st, h, b, SIG_EXCEPTION).await
}

async fn exceptions_monitor_preview_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_EXCEPTION).await?;
    let mut stmt = Statement::from_sql(
        "SELECT fingerprint, any(exceptionType) AS exceptionType, any(message) AS message, count() AS count FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ExceptionItemV3");
    append_common_where(&mut stmt, SIG_EXCEPTION, &req)?;
    append_originals_only(&mut stmt, SIG_EXCEPTION);
    stmt.push_sql(" GROUP BY fingerprint ORDER BY count DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "exceptions": rows }))).into_response())
}

// ============================================================================
// Profiles Endpoints
// ============================================================================

async fn profiles_flamegraph(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT stacktraceHash, sum(value) AS totalValue, count() AS sampleCount FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY stacktraceHash ORDER BY totalValue DESC LIMIT 500");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "nodes": rows }))).into_response())
}

async fn profiles_function_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT stacktraceHash, sum(value) AS selfValue, count() AS samples FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY stacktraceHash ORDER BY selfValue DESC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "functions": rows }))).into_response())
}

async fn profiles_service_hot_spots(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt =
        Statement::from_sql("SELECT primaryEntityId, profileType, sum(value) AS totalValue FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY primaryEntityId, profileType ORDER BY totalValue DESC LIMIT 50");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "hotSpots": rows }))).into_response())
}

async fn profiles_service_activity(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_histogram(st, h, b, SIG_PROFILE, Some("profileType")).await
}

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

    // Fetch samples for this profile under the caller's sample read scope and hydrate
    // frameless samples from ProfileStackV1.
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

async fn profiles_diff_flamegraph(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql("SELECT stacktraceHash, sum(value) AS totalValue FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY stacktraceHash ORDER BY totalValue DESC LIMIT 500");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "diff": rows }))).into_response())
}

async fn profiles_function_focus(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql("SELECT stacktraceHash, sum(value) AS totalValue FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY stacktraceHash ORDER BY totalValue DESC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "callers": [], "callees": [], "nodes": rows })),
    )
        .into_response())
}

async fn profiles_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT profileType, sum(value) AS totalValue, count() AS samples FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY profileType ORDER BY totalValue DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "breakdown": rows }))).into_response())
}

async fn profiles_function_comparison(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let mut stmt = Statement::from_sql("SELECT stacktraceHash, sum(value) AS totalValue FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3");
    append_common_where(&mut stmt, SIG_PROFILE_SAMPLE, &req)?;
    stmt.push_sql(" GROUP BY stacktraceHash ORDER BY totalValue DESC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "comparison": rows }))).into_response())
}

async fn profiles_profile_types(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE).await?;
    let mut stmt = Statement::from_sql("SELECT DISTINCT profileType FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3");
    append_common_where(&mut stmt, SIG_PROFILE, &req)?;
    stmt.push_sql(" ORDER BY profileType ASC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let types: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("profileType")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "profileTypes": types }))).into_response())
}

async fn profiles_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_monitor_preview(st, h, b, SIG_PROFILE).await
}

async fn profiles_trace_presence(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_PROFILE_SAMPLE).await?;
    let trace_ids = extract_opt_string_vec(&req.body, "traceIds").unwrap_or_default();
    if trace_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "traceIds": [] }))).into_response());
    }
    let mut stmt = Statement::from_sql("SELECT DISTINCT traceId FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND traceId IN ");
    stmt.push_text_array_param(&trace_ids, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let found: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("traceId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "traceIds": found }))).into_response())
}

// ============================================================================
// RUM Session Replay Endpoints
// ============================================================================

async fn rum_replay_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 500);
    let mut stmt = Statement::from_sql(
        "SELECT sessionId, rumApplicationId, sessionStartTime AS startTime, \
        sessionEndTime AS endTime, durationMs, updates FROM (\
        SELECT sessionId, any(rumApplicationId) AS rumApplicationId, \
        min(startTime) AS sessionStartTime, max(endTime) AS sessionEndTime, \
        max(durationMs) AS durationMs, count() AS updates FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1");
    append_common_where(&mut stmt, SIG_RUM_SESSION, &req)?;
    stmt.push_sql(&format!(
        " GROUP BY sessionId ORDER BY sessionStartTime DESC LIMIT {limit})"
    ));
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "sessions": rows, "count": rows.len() })),
    )
        .into_response())
}

async fn rum_replay_summaries(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let session_ids = extract_opt_string_vec(&req.body, "sessionIds").unwrap_or_default();
    if session_ids.is_empty() {
        return Ok((StatusCode::OK, Json(json!({ "summaries": [] }))).into_response());
    }
    let mut stmt = Statement::from_sql(
        "SELECT sessionId, sessionStartTime AS startTime, durationMs FROM (\
        SELECT sessionId, min(startTime) AS sessionStartTime, max(durationMs) AS durationMs FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND sessionId IN ");
    stmt.push_text_array_param(&session_ids, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY sessionId)");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "summaries": rows }))).into_response())
}

async fn rum_replay_resolve(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let session_id = req
        .body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?
        .to_string();
    let mut stmt =
        Statement::from_sql("SELECT sessionId, rumApplicationId, startTime, endTime FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(&session_id, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY startTime DESC LIMIT 1");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let session = rows.into_iter().next().unwrap_or(Value::Null);
    Ok((StatusCode::OK, Json(json!({ "session": session }))).into_response())
}

async fn rum_replay_users(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let mut stmt = Statement::from_sql(
        "SELECT identifiedUserId, uniqExact(sessionId) AS sessionCount, max(startTime) AS lastSeenAt FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1");
    append_common_where(&mut stmt, SIG_RUM_SESSION, &req)?;
    stmt.push_sql(
        " AND identifiedUserId != '' GROUP BY identifiedUserId ORDER BY lastSeenAt DESC LIMIT 100",
    );
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "users": rows }))).into_response())
}

async fn rum_replay_user_flow(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let mut stmt = Statement::from_sql("SELECT entryUrl, exitUrl, count() AS transitions FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1");
    append_common_where(&mut stmt, SIG_RUM_SESSION, &req)?;
    stmt.push_sql(" GROUP BY entryUrl, exitUrl ORDER BY transitions DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "flows": rows }))).into_response())
}

async fn rum_replay_manifest(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let session_id = req
        .body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?
        .to_string();
    let mut stmt =
        Statement::from_sql("SELECT tabId, chunkIndex, eventCount, startTime, endTime FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(&session_id, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY chunkIndex ASC LIMIT 2000");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "sessionId": session_id, "chunks": rows })),
    )
        .into_response())
}

async fn rum_replay_chunks(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let session_id = req
        .body
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("sessionId is required".into()))?
        .to_string();
    let mut stmt = Statement::from_sql("SELECT tabId, chunkIndex, payload FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(&session_id, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" ORDER BY chunkIndex ASC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "sessionId": session_id, "chunks": rows })),
    )
        .into_response())
}

async fn rum_replay_heartbeat(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let session_id = req
        .body
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut stmt = Statement::from_sql(
        "SELECT max(chunkIndex) AS maxChunkIndex, max(endTime) AS lastEventAt FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionChunkV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, req.project_id);
    stmt.push_sql(" AND sessionId = ");
    stmt.push_text_param(&session_id, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now()");
    req.service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let beat = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "maxChunkIndex": 0 }));
    Ok((StatusCode::OK, Json(beat)).into_response())
}

async fn rum_replay_ingest_status(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_SESSION).await?;
    let mut stmt = Statement::from_sql(
        "SELECT count() AS sessionCount, max(startTime) AS lastIngestedAt FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumSessionV1");
    append_common_where(&mut stmt, SIG_RUM_SESSION, &req)?;
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let status = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "sessionCount": 0 }));
    Ok((StatusCode::OK, Json(status)).into_response())
}

// ============================================================================
// RUM Product Analytics Endpoints
// ============================================================================

async fn rum_pa_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let mut stmt = Statement::from_sql(
        "SELECT count() AS totalEvents, uniqExact(sessionId) AS uniqueSessions, uniqExact(personKey) AS uniquePeople FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let summary = rows
        .first()
        .cloned()
        .unwrap_or_else(|| json!({ "totalEvents": 0, "uniqueSessions": 0, "uniquePeople": 0 }));
    Ok((StatusCode::OK, Json(summary)).into_response())
}

async fn rum_pa_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_histogram(st, h, b, SIG_RUM_PA_EVENT, None).await
}

async fn rum_pa_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let by = req
        .body
        .get("by")
        .and_then(Value::as_str)
        .and_then(|c| bare_identifier(c).ok())
        .filter(|c| {
            find_ch_table("RumProductAnalyticsEventV1").is_some_and(|t| t.find_column(c).is_some())
        })
        .unwrap_or("name");
    let mut stmt = Statement::from_sql(format!(
        "SELECT {by} AS key, count() AS count, uniqExact(personKey) AS uniquePeople FROM "
    ));
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" GROUP BY key ORDER BY count DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "breakdown": rows }))).into_response())
}

async fn rum_pa_people(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let mut stmt = Statement::from_sql(
        "SELECT personKey, count() AS eventCount, uniqExact(sessionId) AS sessionCount, max(time) AS lastSeenAt FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" GROUP BY personKey ORDER BY lastSeenAt DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "people": rows }))).into_response())
}

async fn rum_pa_person(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let person_key = req
        .body
        .get("personKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("personKey is required".into()))?
        .to_string();
    let mut stmt = Statement::from_sql("SELECT time, kind, name, sessionId, properties FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" AND personKey = ");
    stmt.push_text_param(&person_key, ParamOptions::plain());
    stmt.push_sql(" ORDER BY time DESC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "personKey": person_key, "events": rows })),
    )
        .into_response())
}

async fn rum_pa_event_names(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let mut stmt = Statement::from_sql("SELECT name, count() AS count FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" GROUP BY name ORDER BY count DESC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "eventNames": rows }))).into_response())
}

async fn rum_pa_event_trend(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_histogram(st, h, b, SIG_RUM_PA_EVENT, Some("name")).await
}

async fn rum_pa_event_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    rum_pa_breakdown(State(st), h, Json(b)).await
}

async fn rum_pa_event_properties(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let mut stmt =
        Statement::from_sql("SELECT DISTINCT arrayJoin(mapKeys(properties)) AS propertyKey FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" ORDER BY propertyKey ASC LIMIT 200");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let keys: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("propertyKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "properties": keys }))).into_response())
}

async fn rum_pa_funnel(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let steps = extract_opt_string_vec(&req.body, "steps").unwrap_or_default();
    if steps.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "steps is required for funnel query".into(),
        ));
    }
    let mut stmt = Statement::from_sql("SELECT name, uniqExact(personKey) AS uniquePeople FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" AND name IN ");
    stmt.push_text_array_param(&steps, ParamOptions::plain());
    stmt.push_sql(" GROUP BY name");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "steps": steps, "counts": rows })),
    )
        .into_response())
}

async fn rum_pa_retention(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_RUM_PA_EVENT).await?;
    let mut stmt = Statement::from_sql(
        "SELECT toStartOfDay(time) AS cohortDay, uniqExact(personKey) AS activePeople FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".RumProductAnalyticsEventV1");
    append_common_where(&mut stmt, SIG_RUM_PA_EVENT, &req)?;
    stmt.push_sql(" GROUP BY cohortDay ORDER BY cohortDay ASC LIMIT 90");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "cohorts": rows }))).into_response())
}

// ============================================================================
// Service Topology, Telemetry Health & Network Flows Endpoints
// ============================================================================

async fn network_traffic_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_NETFLOW).await?;
    let mut stmt = Statement::from_sql(
        "SELECT sourceIp, destinationIp, protocol, sum(bytes) AS totalBytes, sum(packets) AS totalPackets FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".NetworkFlowV1");
    append_common_where(&mut stmt, SIG_NETFLOW, &req)?;
    stmt.push_sql(" GROUP BY sourceIp, destinationIp, protocol ORDER BY totalBytes DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "topTalkers": rows }))).into_response())
}

async fn network_traffic_find_address(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_NETFLOW).await?;
    let query_text = req
        .body
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut stmt =
        Statement::from_sql("SELECT sourceIp AS address, sum(bytes) AS totalBytes FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".NetworkFlowV1");
    append_common_where(&mut stmt, SIG_NETFLOW, &req)?;
    if !query_text.is_empty() {
        stmt.push_sql(" AND sourceIp ILIKE ");
        stmt.push_text_param(
            &format!("%{}%", escape_ilike_pattern(&query_text)),
            ParamOptions::plain(),
        );
    }
    stmt.push_sql(" GROUP BY address ORDER BY totalBytes DESC LIMIT 50");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "addresses": rows }))).into_response())
}

async fn network_traffic_usage_summary(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_NET_USAGE).await?;
    let mut stmt = Statement::from_sql(
        "SELECT kind, sum(receivedBytes) AS receivedBytes, sum(sentBytes) AS sentBytes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".NetworkTrafficUsageV1");
    append_common_where(&mut stmt, SIG_NET_USAGE, &req)?;
    stmt.push_sql(" GROUP BY kind ORDER BY (receivedBytes + sentBytes) DESC LIMIT 100");
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((StatusCode::OK, Json(json!({ "usage": rows }))).into_response())
}

async fn network_traffic_usage_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&h, b, SIG_NET_USAGE).await?;
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 500);
    let mut stmt = Statement::from_sql(
        "SELECT kind, entityKey, entityName, sum(receivedBytes) AS receivedBytes, sum(sentBytes) AS sentBytes FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".NetworkTrafficUsageV1");
    append_common_where(&mut stmt, SIG_NET_USAGE, &req)?;
    stmt.push_sql(&format!(" GROUP BY kind, entityKey, entityName ORDER BY (receivedBytes + sentBytes) DESC LIMIT {limit}"));
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "items": rows, "count": rows.len() })),
    )
        .into_response())
}
