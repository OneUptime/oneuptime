//! Complete `TelemetryAPI` routes (`/telemetry/*` and `/network-traffic/*`),
//! with tenant/RBAC/`@OwnedThrough` scoping, full per-signal filter builders,
//! parameterized ClickHouse SQL, parallel per-facet timeouts, streaming exports,
//! monitor previews, error pattern clustering, LLM observability usage & setup checks,
//! and delegates to [`crate::profiles_api`], [`crate::product_analytics_api`],
//! [`crate::network_traffic_api`], [`crate::session_replay`], [`crate::llm_conversations`],
//! and [`crate::source_maps`].

mod attribute_lists;
mod attributes_facets;
mod charts;
mod facet_counts;
mod insights;
mod logs;
mod logs_context;
mod metrics_exceptions_profiles;
mod minute_sums;
mod resource_facets;
mod resources_in_rows;
mod trace_charts;
mod traces_llm;

pub use attribute_lists::VariableValues;
use attribute_lists::*;
use attributes_facets::*;
use charts::*;
use facet_counts::run_signal_facets;
use insights::{metrics_insights, traces_insights};
use logs::*;
use logs_context::logs_context;
use metrics_exceptions_profiles::*;
use minute_sums::*;
use resource_facets::*;
use resources_in_rows::ResourcesInRows;
use trace_charts::traces_analytics;
pub use traces_llm::*;

pub(super) use crate::base_api::{rows_to_csv, schema_table, serialize_analytics_row_for_wire};
pub(super) use crate::caller::RequestCaller;
pub(super) use crate::hashed_address::{self, HashedAddressSignal};
pub(super) use crate::llm_conversations::{llm_answer_stats, llm_conversation, llm_conversations};
pub(super) use crate::network_traffic;
pub(super) use crate::network_traffic_api::{
    network_traffic_usage_list, network_traffic_usage_summary,
};
pub(super) use crate::pprof::{
    encode_and_compress_pprof, hydrate_profile_sample_rows, PprofProfile, PprofSample,
};
pub(super) use crate::product_analytics_api::{
    rum_pa_breakdown, rum_pa_event_breakdown, rum_pa_event_names, rum_pa_event_properties,
    rum_pa_event_trend, rum_pa_funnel, rum_pa_people, rum_pa_person, rum_pa_retention,
    rum_pa_summary, rum_pa_trend,
};
pub(super) use crate::profiles_api::{
    profiles_breakdown, profiles_diff_flamegraph, profiles_flamegraph,
    profiles_function_comparison, profiles_function_focus, profiles_function_list,
    profiles_monitor_preview, profiles_profile_types, profiles_service_activity,
    profiles_service_hot_spots, profiles_trace_presence,
};
pub(super) use crate::promql_loki::explain_empty_query;
pub(super) use crate::query_rewrites::{
    append_resource_scopes_to_statement, resolve_resource_entity_scopes,
    EXCLUDED_RESOURCE_FILTERS_KEY, RESOURCE_FILTERS_KEY,
};
pub(super) use crate::scope::{
    authorize_and_scope_query, CallerContext, OperationKind, ScopeError, TelemetryReadScope,
    TelemetryServiceFilter,
};
pub(super) use crate::session_replay::{
    exceptions_hashed_address_search, logs_hashed_address_search, rum_replay_chunks,
    rum_replay_for_exception, rum_replay_heartbeat, rum_replay_ingest_status, rum_replay_list,
    rum_replay_manifest, rum_replay_resolve, rum_replay_summaries, rum_replay_target,
    rum_replay_user_flow, rum_replay_users, rum_replay_views, traces_hashed_address_search,
};
pub(super) use crate::source_maps::resolve_stack_trace_handler;
pub(super) use crate::{attach_request_id, AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::{Path, Query, State};
pub(super) use axum::http::{header, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post};
pub(super) use axum::{Json, Router};
pub(super) use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
pub(super) use ou_db_ch::{
    all_mutable_metric_names, any_kept_out_of_plan, append_attribute_operator_filter,
    attribute_keys, attribute_value, escape_ilike_pattern, format_clickhouse_datetime,
    format_clickhouse_datetime64, has_attribute, is_found_fast, is_mutable_metric_name,
    parse_datetime_value, rows_with_attribute, split_attribute_filters,
    validate_and_canonicalize_timezone, ChParamType, ExceptionSpanScope, FindRequest, ParamOptions,
    QueryGuardrailTier, QuerySettings, SortOrder, Statement, StatementGenerator,
    MAX_WILDCARD_PATTERNS,
};
pub(super) use ou_model_hooks::metric_name::stored_metric_name;
pub(super) use ou_schema_ir::ChTableDescriptor;
pub(super) use ou_telemetry::mobile_app_telemetry::STORED_APP_INSTALL_SQL;
pub(super) use ou_wire::copy_safe_json_value;
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use tokio::task::JoinSet;
pub(super) use uuid::Uuid;

/// Telemetry signal descriptor binding each `/telemetry/<signal>/*` route family
/// to its ClickHouse table and timestamp/resource columns.
#[derive(Debug, Clone, Copy)]
pub(super) struct SignalSpec {
    pub(super) table: &'static str,
    pub(super) ts_col: &'static str,
    pub(super) resource_col: &'static str,
    pub(super) has_retention: bool,
    /// The columns a facet or a chart may name. Any other name is that of an attribute, though
    /// the table may have a column called so too.
    pub(super) dimensions: &'static [&'static str],
}

pub(super) const SIG_LOG: SignalSpec = SignalSpec {
    table: "LogItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &["severityText", "primaryEntityId", "traceId", "spanId"],
};
pub(super) const SIG_TRACE: SignalSpec = SignalSpec {
    table: "SpanItemV3",
    ts_col: "startTime",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &[
        "primaryEntityId",
        "traceId",
        "spanId",
        "parentSpanId",
        "name",
        "kind",
        "statusCode",
        "isRootSpan",
        "isEntrySpan",
        "hasException",
    ],
};
pub(super) const SIG_METRIC: SignalSpec = SignalSpec {
    table: "MetricItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &["primaryEntityId", "name"],
};
pub(super) const SIG_EXCEPTION: SignalSpec = SignalSpec {
    table: "ExceptionItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &[
        "primaryEntityId",
        "exceptionType",
        "environment",
        "fingerprint",
        "traceId",
        "spanId",
        "escaped",
        "release",
    ],
};
pub(super) const SIG_SECURITY: SignalSpec = SignalSpec {
    table: "SecurityEventItemV1",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &["primaryEntityId"],
};
pub(super) const SIG_PROFILE: SignalSpec = SignalSpec {
    table: "ProfileItemV3",
    ts_col: "startTime",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &["primaryEntityId"],
};
pub(super) const SIG_PROFILE_SAMPLE: SignalSpec = SignalSpec {
    table: "ProfileSampleItemV3",
    ts_col: "time",
    resource_col: "primaryEntityId",
    has_retention: true,
    dimensions: &["primaryEntityId"],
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
        .route("/telemetry/traces/insights", post(traces_insights))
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
        .route("/telemetry/metrics/insights", post(metrics_insights))
        .route(
            "/telemetry/metrics/has-exemplars",
            post(metrics_has_exemplars),
        )
        .route("/telemetry/metrics/for-trace", post(metrics_for_trace))
        .route(
            "/telemetry/metrics/explain-empty-query",
            post(explain_empty_query),
        )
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
// Shared Scoping, Filtering, Hashed-Address Binding, Parsing & SQL Helpers
// ============================================================================

/// Active project-scoped IP scrub-hash context (`HashedAddressTokens`), supporting
/// both the current and optional previous `ENCRYPTION_SECRET` during key rotation.
#[derive(Debug, Clone)]
pub(super) struct HashedAddressContext {
    project_id: String,
    secrets: Vec<String>,
}

impl HashedAddressContext {
    pub(super) fn new(
        project_id: impl Into<String>,
        primary_secret: &str,
        previous_secret: Option<&str>,
    ) -> Self {
        let mut secrets = vec![primary_secret.to_string()];
        if let Some(prev) = previous_secret.map(str::trim).filter(|s| !s.is_empty()) {
            if prev != primary_secret {
                secrets.push(prev.to_string());
            }
        }
        Self {
            project_id: project_id.into(),
            secrets,
        }
    }

    /// Returns all distinct hashed forms of `text` across active encryption secrets.
    pub(super) fn hashed_forms_of(&self, text: &str) -> Vec<String> {
        let mut out = Vec::new();
        for secret in &self.secrets {
            if let Some(hashed) = hashed_address::hashed_form_of(secret, &self.project_id, text) {
                if hashed != text && !out.contains(&hashed) {
                    out.push(hashed);
                }
            }
        }
        out
    }

    /// Expands a list of exact-match string values with their hashed forms, returning
    /// `(expanded_values, keep_out_of_plan)`.
    pub(super) fn expand_list(&self, values: &[String]) -> (Vec<String>, bool) {
        let mut bound = values.to_vec();
        let mut seen: HashSet<String> = values.iter().cloned().collect();
        for v in values {
            for hashed in self.hashed_forms_of(v) {
                if seen.insert(hashed.clone()) {
                    bound.push(hashed);
                }
            }
        }
        let keep_out = any_kept_out_of_plan(&bound);
        (bound, keep_out)
    }

    fn expand_json_strings(&self, values: &[Value]) -> Option<Vec<Value>> {
        let mut bound = values.to_vec();
        let mut seen: HashSet<String> = values
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect();
        let mut changed = false;
        for v in values {
            let Some(s) = v.as_str() else {
                continue;
            };
            for hashed in self.hashed_forms_of(s) {
                if seen.insert(hashed.clone()) {
                    bound.push(Value::String(hashed));
                    changed = true;
                }
            }
        }
        changed.then_some(bound)
    }

    fn escape_wildcards(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            if matches!(ch, '\\' | '*' | '?') {
                out.push('\\');
            }
            out.push(ch);
        }
        out
    }

    /// Binds one serialized attribute filter value (`string`, `string[]`, or `{_type, value}`),
    /// matching Node's `HashedAddressSearch.bindSerializedValue`.
    pub(super) fn bind_serialized_value(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => {
                let forms = self.hashed_forms_of(s);
                if forms.is_empty() {
                    value.clone()
                } else {
                    let mut arr = Vec::with_capacity(1 + forms.len());
                    arr.push(Value::String(s.clone()));
                    for h in forms {
                        arr.push(Value::String(h));
                    }
                    Value::Array(arr)
                }
            }
            Value::Array(arr) => {
                if arr.is_empty() {
                    return value.clone();
                }
                let all_ops = arr.iter().all(|entry| {
                    entry
                        .as_object()
                        .and_then(|o| o.get("_type"))
                        .and_then(Value::as_str)
                        .is_some()
                });
                if all_ops {
                    return Value::Array(
                        arr.iter()
                            .map(|entry| self.bind_serialized_value(entry))
                            .collect(),
                    );
                }
                match self.expand_json_strings(arr) {
                    Some(bound) => Value::Array(bound),
                    None => value.clone(),
                }
            }
            Value::Object(obj) => {
                let Some(op_type) = obj.get("_type").and_then(Value::as_str) else {
                    return value.clone();
                };
                let raw = obj.get("value").unwrap_or(&Value::Null);
                match op_type {
                    "EqualTo" | "NotEqual" => {
                        let Some(s) = raw.as_str() else {
                            return value.clone();
                        };
                        let forms = self.hashed_forms_of(s);
                        if forms.is_empty() {
                            return value.clone();
                        }
                        let mut vals = Vec::with_capacity(1 + forms.len());
                        vals.push(Value::String(s.to_string()));
                        for h in forms {
                            vals.push(Value::String(h));
                        }
                        let target_op = if op_type == "EqualTo" {
                            "Includes"
                        } else {
                            "IncludesNone"
                        };
                        json!({ "_type": target_op, "value": vals })
                    }
                    "Includes" | "IncludesNone" => {
                        let Some(arr) = raw.as_array() else {
                            return value.clone();
                        };
                        match self.expand_json_strings(arr) {
                            Some(bound) => json!({ "_type": op_type, "value": bound }),
                            None => value.clone(),
                        }
                    }
                    "Search" | "NotContains" | "StartsWith" | "EndsWith" => {
                        let Some(s) = raw.as_str() else {
                            return value.clone();
                        };
                        let forms = self.hashed_forms_of(s);
                        if forms.is_empty() {
                            return value.clone();
                        }
                        let to_glob = |lit: &str| match op_type {
                            "StartsWith" => format!("{}*", Self::escape_wildcards(lit)),
                            "EndsWith" => format!("*{}", Self::escape_wildcards(lit)),
                            _ => format!("*{}*", Self::escape_wildcards(lit)),
                        };
                        let mut globs = Vec::with_capacity(1 + forms.len());
                        globs.push(to_glob(s));
                        for h in forms {
                            globs.push(to_glob(&h));
                        }
                        let target_op = if op_type == "NotContains" {
                            "NotWildcard"
                        } else {
                            "Wildcard"
                        };
                        json!({ "_type": target_op, "value": globs })
                    }
                    "Wildcard" | "NotWildcard" => {
                        let globs: Vec<Value> = match raw {
                            Value::String(s) => vec![Value::String(s.clone())],
                            Value::Array(arr) => arr.clone(),
                            _ => return value.clone(),
                        };
                        match self.expand_json_strings(&globs) {
                            Some(bound) if bound.len() <= MAX_WILDCARD_PATTERNS => {
                                json!({ "_type": op_type, "value": bound })
                            }
                            _ => value.clone(),
                        }
                    }
                    _ => value.clone(),
                }
            }
            _ => value.clone(),
        }
    }

    pub(super) fn bind_serialized_attributes(
        &self,
        attrs: &Map<String, Value>,
    ) -> Map<String, Value> {
        let mut out = Map::with_capacity(attrs.len());
        for (k, v) in attrs {
            out.insert(k.clone(), self.bind_serialized_value(v));
        }
        out
    }
}

fn collect_json_strings(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) if !s.is_empty() => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out);
            }
        }
        Value::Object(obj) => {
            if obj.get("_type").and_then(Value::as_str).is_some() {
                if let Some(inner) = obj.get("value") {
                    collect_json_strings(inner, out);
                }
            } else {
                for v in obj.values() {
                    collect_json_strings(v, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_candidate_hashed_texts_from_obj(obj: &Map<String, Value>, out: &mut Vec<String>) {
    for key in [
        "bodySearchText",
        "body",
        "bodyContains",
        "nameSearchText",
        "spanName",
        "statusMessageSearchText",
        "messageSearchText",
        "message",
        "messageContains",
        "searchText",
        "spanNames",
        "excludedSpanNames",
        "spanNameSearches",
        "statusMessages",
        "attributes",
        "attributeSearches",
        "facetSearchText",
    ] {
        if let Some(v) = obj.get(key) {
            collect_json_strings(v, out);
        }
    }
}

fn collect_candidate_hashed_texts(body: &Map<String, Value>) -> Vec<String> {
    let mut texts = Vec::new();
    collect_candidate_hashed_texts_from_obj(body, &mut texts);
    for nested_key in ["exceptionMonitor", "logMonitor", "traceMonitor"] {
        if let Some(nested) = body.get(nested_key).and_then(Value::as_object) {
            collect_candidate_hashed_texts_from_obj(nested, &mut texts);
        }
    }
    texts
}

fn bind_attributes_in_object(obj: &mut Map<String, Value>, ctx: &HashedAddressContext) {
    if let Some(attrs) = obj.get("attributes").and_then(Value::as_object).cloned() {
        obj.insert(
            "attributes".into(),
            Value::Object(ctx.bind_serialized_attributes(&attrs)),
        );
    }
}

/// Appends `<column_sql> ILIKE '%escaped%'` or, when `hashed` produces hashed-IP forms,
/// `(<column_sql> ILIKE '%escaped%' OR <column_sql> ILIKE '%hashed%')` keeping both
/// parameters out of ClickHouse's query plan/logs (`HashedAddressSearch.containsCondition`, #11623).
pub(super) fn append_ilike_with_hashed(
    stmt: &mut Statement,
    column_sql: &str,
    text: &str,
    hashed: Option<&HashedAddressContext>,
) {
    let mut candidates = vec![text.to_string()];
    if let Some(ctx) = hashed {
        candidates.extend(ctx.hashed_forms_of(text));
    }
    let opts = if candidates.len() > 1 || any_kept_out_of_plan(&candidates) {
        ParamOptions::keep_out_of_plan()
    } else {
        ParamOptions::plain()
    };
    if candidates.len() > 1 {
        stmt.push_sql("(");
    }
    for (idx, candidate) in candidates.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.push_sql(column_sql);
        stmt.push_sql(" ILIKE ");
        stmt.push_text_param(&format!("%{}%", escape_ilike_pattern(candidate)), opts);
    }
    if candidates.len() > 1 {
        stmt.push_sql(")");
    }
}

/// Appends that the row's attribute `attr_key` holds `text`, with hashed-IP expansion when active.
pub(super) fn append_attr_ilike_with_hashed(
    stmt: &mut Statement,
    attr_key: &str,
    text: &str,
    hashed: Option<&HashedAddressContext>,
) {
    let mut candidates = vec![text.to_string()];
    if let Some(ctx) = hashed {
        candidates.extend(ctx.hashed_forms_of(text));
    }
    let opts = if candidates.len() > 1 || any_kept_out_of_plan(&candidates) {
        ParamOptions::keep_out_of_plan()
    } else {
        ParamOptions::plain()
    };
    if candidates.len() > 1 {
        stmt.push_sql("(");
    }
    for (idx, candidate) in candidates.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        stmt.append(&attribute_value(attr_key));
        stmt.push_sql(" ILIKE ");
        stmt.push_text_param(&format!("%{}%", escape_ilike_pattern(candidate)), opts);
    }
    if candidates.len() > 1 {
        stmt.push_sql(")");
    }
}

pub(super) struct ScopedSignalRequest {
    pub(super) caller: CallerContext,
    pub(super) project_id: String,
    pub(super) scope: TelemetryReadScope,
    pub(super) service_filter: TelemetryServiceFilter,
    pub(super) resource_scopes: Vec<Value>,
    pub(super) hashed_addresses: Option<HashedAddressContext>,
    pub(super) body: Map<String, Value>,
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
}

/// Whether a choice of hosts, clusters or other resources keeps the rows that name one as well as
/// those that are filed under it.
pub(super) fn is_filtered_by_resources(sig: SignalSpec) -> bool {
    [SIG_LOG.table, SIG_TRACE.table, SIG_EXCEPTION.table].contains(&sig.table)
}

pub(super) async fn prepare_signal_request_with_default_hours(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_lookback_hours: i64,
) -> Result<ScopedSignalRequest, AnalyticsApiError> {
    let (caller, project_id, scope) =
        authorize_guarded_caller(headers, Some(&raw_body), sig.table, "Invalid Project ID").await?;

    let safe = copy_safe_json_value(&raw_body);
    let mut body = safe.as_object().cloned().unwrap_or_default();
    validate_signal_filter_types(&body)?;

    let requested = extract_opt_string_vec(&body, "serviceIds")
        .or_else(|| extract_opt_string_vec(&body, "telemetryServiceIds"))
        .or_else(|| extract_opt_string_vec(&body, "rumApplicationIds"))
        .or_else(|| extract_opt_string_vec(&body, "networkDeviceIds"))
        .or_else(|| {
            ["exceptionMonitor", "logMonitor", "traceMonitor"]
                .iter()
                .find_map(|nested| {
                    body.get(*nested).and_then(Value::as_object).and_then(|o| {
                        extract_opt_string_vec(o, "telemetryServiceIds")
                            .or_else(|| extract_opt_string_vec(o, "serviceIds"))
                    })
                })
        });
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let resource_scopes = if is_filtered_by_resources(sig)
        && (body.contains_key(RESOURCE_FILTERS_KEY)
            || body.contains_key(EXCLUDED_RESOURCE_FILTERS_KEY))
    {
        resolve_resource_entity_scopes(
            body.get(RESOURCE_FILTERS_KEY),
            body.get(EXCLUDED_RESOURCE_FILTERS_KEY),
            state.pg_pool().or_else(|| headers.pg_pool()),
            Some(&project_id),
        )
        .await
    } else {
        Vec::new()
    };

    let hashed_addresses = if let Some(signal) = HashedAddressSignal::from_table_name(sig.table) {
        let candidate_texts = collect_candidate_hashed_texts(&body);
        if hashed_address::holds_any_scrubbed_address(&candidate_texts)
            && hashed_address::project_is_hashing_addresses(
                state.pg_pool().or_else(|| headers.pg_pool()),
                &project_id,
                signal,
            )
            .await
        {
            let ctx = HashedAddressContext::new(
                project_id.clone(),
                &state.encryption_secret(),
                state.previous_encryption_secret().as_deref(),
            );
            bind_attributes_in_object(&mut body, &ctx);
            for nested_key in ["exceptionMonitor", "logMonitor", "traceMonitor"] {
                if let Some(nested) = body.get_mut(nested_key).and_then(Value::as_object_mut) {
                    bind_attributes_in_object(nested, &ctx);
                }
            }
            Some(ctx)
        } else {
            None
        }
    } else {
        None
    };

    let now = Utc::now();
    let end = parse_opt_body_datetime(&body, &["endTime", "endsAt", "endDate"])?.unwrap_or(now);
    let start = parse_opt_body_datetime(&body, &["startTime", "startsAt", "startDate"])?
        .unwrap_or_else(|| end - ChronoDuration::hours(default_lookback_hours));

    Ok(ScopedSignalRequest {
        caller,
        project_id,
        scope,
        service_filter,
        resource_scopes,
        hashed_addresses,
        body,
        start,
        end,
    })
}

pub(super) async fn prepare_signal_request(
    state: &AnalyticsApiState,
    headers: &RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<ScopedSignalRequest, AnalyticsApiError> {
    prepare_signal_request_with_default_hours(state, headers, raw_body, sig, 1).await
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
            .map_err(|err| match err {
                ScopeError::PaymentRequired(_) => AnalyticsApiError::from(err),
                _ => refused_as_nodes_guard(&caller),
            })?;
    let project_id = caller
        .tenant_id
        .clone()
        .ok_or(AnalyticsApiError::BadData(no_project.to_string()))?;
    Ok((caller, project_id, scope))
}

pub(super) const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

pub(super) fn refused_as_nodes_guard(caller: &CallerContext) -> AnalyticsApiError {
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

pub(crate) fn parse_opt_body_datetime(
    body: &Map<String, Value>,
    keys: &[&str],
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    for &key in keys {
        match body.get(key) {
            None | Some(Value::Null) => continue,
            Some(Value::String(text)) if text.trim().is_empty() => continue,
            Some(value) => {
                return parse_datetime_value(value)
                    .map(Some)
                    .map_err(|_| AnalyticsApiError::BadData(format!("{key} is not a valid date")));
            }
        }
    }
    Ok(None)
}

/// Refuses telemetry filter fields sent with the wrong JSON type instead of
/// silently ignoring them and returning unfiltered results (#21753).
pub(crate) fn validate_signal_filter_types(
    body: &Map<String, Value>,
) -> Result<(), AnalyticsApiError> {
    const STRING_LIST_KEYS: &[&str] = &[
        "serviceIds",
        "telemetryServiceIds",
        "rumApplicationIds",
        "networkDeviceIds",
        "excludedServiceIds",
        "entityKeys",
        "severityTexts",
        "excludedSeverityTexts",
        "traceIds",
        "spanIds",
        "sessionIds",
        "spanKinds",
        "excludedSpanKinds",
        "spanNames",
        "excludedSpanNames",
        "spanNameSearches",
        "statusMessages",
        "exceptionTypes",
        "excludedExceptionTypes",
        "environments",
        "excludedEnvironments",
        "fingerprints",
        "metricNames",
    ];
    for &key in STRING_LIST_KEYS {
        let Some(value) = body.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let Some(arr) = value.as_array() else {
            return Err(AnalyticsApiError::BadData(format!(
                "{key} must be an array of strings."
            )));
        };
        for item in arr {
            let is_text = item.is_string()
                || item
                    .as_object()
                    .and_then(|o| o.get("value"))
                    .is_some_and(Value::is_string);
            if !is_text {
                return Err(AnalyticsApiError::BadData(format!(
                    "{key} must contain only strings."
                )));
            }
        }
    }

    const STRING_KEYS: &[&str] = &[
        "bodySearchText",
        "body",
        "bodyContains",
        "nameSearchText",
        "spanName",
        "statusMessageSearchText",
        "messageSearchText",
        "message",
        "messageContains",
    ];
    for &key in STRING_KEYS {
        let Some(value) = body.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        if !value.is_string() {
            return Err(AnalyticsApiError::BadData(format!(
                "{key} must be a string."
            )));
        }
    }

    if let Some(attrs) = body.get("attributes").filter(|v| !v.is_null()) {
        if !attrs.is_object() {
            return Err(AnalyticsApiError::BadData(
                "attributes must be an object.".to_string(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn extract_opt_string_vec(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    body.get(key).and_then(Value::as_array).map(|arr| {
        if arr.is_empty() {
            return Vec::new();
        }
        let non_empty: Vec<String> = arr
            .iter()
            .filter_map(|v| {
                v.as_str().or_else(|| {
                    v.as_object()
                        .and_then(|o| o.get("value"))
                        .and_then(Value::as_str)
                })
            })
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        // A non-empty list holding only empty strings (`[""]`) must stay a filter
        // that matches nothing rather than being dropped (#21753).
        if non_empty.is_empty() {
            vec![String::new()]
        } else {
            non_empty
        }
    })
}

pub(super) fn extract_group_by_vec(body: &Map<String, Value>) -> Vec<String> {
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

pub(super) fn format_bucket_iso(val: Option<&Value>) -> String {
    val.and_then(|v| parse_datetime_value(v).ok())
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| val.and_then(Value::as_str).unwrap_or("").to_string())
}

/// Computes Node's default histogram bucket size in minutes (`computeDefaultBucketSize`).
pub(super) fn compute_bucket_minutes(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    requested: Option<u64>,
) -> u64 {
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

/// The time zone at whose midnights a chart's bars of a day start: the one the request names. Bars
/// of any other width start at the same moments in every zone. A name that is none is refused.
pub(super) fn bucket_timezone(
    body: &Map<String, Value>,
    bucket_minutes: u64,
) -> Result<Option<String>, AnalyticsApiError> {
    let Some(named) = body.get("timezone").filter(|named| !named.is_null()) else {
        return Ok(None);
    };
    let zone = validate_and_canonicalize_timezone(named.as_str().unwrap_or_default())?;
    Ok((bucket_minutes == 1440).then_some(zone))
}

/// What a chart's statement calls the start of a bucket. Not `time`: the logs and the exceptions
/// have a column of that name, and ClickHouse would read `time` in `WHERE` as the bucket's start.
/// A window that opens within a bucket would lose the rows of that bucket, and one that closes
/// within a bucket would gain the rows after its end.
pub(super) const BUCKET: &str = "bucket";

pub(super) fn bucket_sql_expr(ts_col: &str, bucket_minutes: u64, tz: Option<&str>) -> String {
    if bucket_minutes >= 1440 {
        if let Some(t) = tz {
            let zone = ou_db_ch::quote_clickhouse_string(t);
            // Convert the local midnight instant back to UTC so callers receive the
            // true UTC timestamp of the reader's day boundary, matching Node (#21760).
            return format!(
                "toTimeZone(toDateTime(toStartOfDay({ts_col}, {zone}), {zone}), 'UTC')"
            );
        }
    }
    format!("toStartOfInterval({ts_col}, INTERVAL {bucket_minutes} MINUTE)")
}

/// What a request asks of rows, in the order that ClickHouse is to hold a row to it.
///
/// For a value that is compared, ClickHouse asks its indexes, and those say what the rows of every
/// project in a part of the table hold. What may take long on a single row comes after all of
/// those: how long it took on the caller's own rows would tell whether that part was read. Of the
/// rest, what is read fastest comes first.
#[derive(Default, PartialEq)]
pub(super) struct Filters {
    /// What a column is compared with.
    pub(super) values: Statement,
    /// The texts that are looked for in a column, and found fast.
    fast_searches: Statement,
    /// What a row's attributes and its entities are compared with. They take the longest to read.
    pub(super) attributes: Statement,
    /// Every other search, and patterns.
    pub(super) searches: Statement,
}

impl Filters {
    /// Where a search of a column for `text` belongs.
    pub(super) fn searches_for(&mut self, text: &str) -> &mut Statement {
        if is_found_fast(text) {
            &mut self.fast_searches
        } else {
            &mut self.searches
        }
    }

    /// Adds the filters on attributes that `body` has.
    pub(super) fn push_attributes(
        &mut self,
        body: &Map<String, Value>,
    ) -> Result<(), AnalyticsApiError> {
        if let Some(attributes) = body.get("attributes").and_then(Value::as_object) {
            let (values, searches) = split_attribute_filters(attributes, validate_attribute_key)?;
            self.attributes.append(&values);
            self.searches.append(&searches);
        }
        Ok(())
    }

    fn in_order(&self) -> [&Statement; 4] {
        [
            &self.values,
            &self.fast_searches,
            &self.attributes,
            &self.searches,
        ]
    }

    pub(super) fn is_empty(&self) -> bool {
        self.in_order().iter().all(|part| part.is_empty())
    }

    pub(super) fn append_to(&self, stmt: &mut Statement) {
        for part in self.in_order() {
            stmt.append(part);
        }
    }
}

/// Keeps the rows that the caller may read, and of those the ones that the request is of: by what
/// `push_own` adds, the filters that this signal has, and by those that any may have.
///
/// ClickHouse works a condition out on the rows that those before it leave, so the ones that say
/// what the caller may read come first.
pub(super) fn append_common_where(
    stmt: &mut Statement,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
    push_own: impl FnOnce(&mut Filters) -> Result<(), AnalyticsApiError>,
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
    let mut filters = Filters::default();
    push_own(&mut filters)?;
    append_row_filters(&mut filters, sig, req)?;
    filters.append_to(stmt);
    Ok(())
}

/// The filters that any signal may have and only its rows can answer: the resources they came
/// from, their attributes, and the exception that spans were recorded in.
pub(super) fn append_row_filters(
    filters: &mut Filters,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
) -> Result<(), AnalyticsApiError> {
    if sig.table == SIG_TRACE.table {
        append_exception_span_scope(&mut filters.values, req)?;
    }
    let stmt = &mut filters.attributes;
    if !req.resource_scopes.is_empty() {
        append_resource_scopes_to_statement(stmt, &req.resource_scopes);
    }
    if let Some(ek) = extract_opt_string_vec(&req.body, "entityKeys").filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND hasAny(entityKeys, ");
        stmt.push_text_array_param(&ek, ParamOptions::plain());
        stmt.push_sql(")");
    }
    filters.push_attributes(&req.body)
}

/// Keeps the spans that the exception of the request was recorded in, by the filter of the list
/// of spans that is beside the chart. A request that names no exception properly is refused: it
/// would count every span under the exception's heading.
fn append_exception_span_scope(
    stmt: &mut Statement,
    req: &ScopedSignalRequest,
) -> Result<(), AnalyticsApiError> {
    let Some(asked) = req.body.get("exceptionScope").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let of_a_service = |scope: &ExceptionSpanScope| {
        let id = scope.primary_entity_id();
        id.is_none_or(|id| Uuid::parse_str(id).is_ok())
    };
    let scope = ExceptionSpanScope::read(asked)
        .filter(of_a_service)
        .ok_or_else(|| {
            AnalyticsApiError::BadData(
                "exceptionScope must have a fingerprint and, optionally, a primaryEntityId UUID."
                    .into(),
            )
        })?;
    scope.append_to(stmt, None, &req.project_id, req.start, req.end);
    Ok(())
}

/// Appends all Log viewer filter predicates (`severityTexts`, `excludedSeverityTexts`,
/// `bodySearchText`, `traceIds`, `spanIds`, `sessionIds`).
pub(super) fn append_log_filters(
    filters: &mut Filters,
    body: &Map<String, Value>,
    hashed: Option<&HashedAddressContext>,
) {
    let stmt = &mut filters.values;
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
        .or_else(|| body.get("bodyContains"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let searches = filters.searches_for(search);
        searches.push_sql(" AND ");
        append_ilike_with_hashed(searches, "body", search, hashed);
    }
    let stmt = &mut filters.values;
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
pub(super) fn append_trace_filters(
    filters: &mut Filters,
    body: &Map<String, Value>,
    hashed: Option<&HashedAddressContext>,
) -> Result<(), AnalyticsApiError> {
    let stmt = &mut filters.values;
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
        let (vals, keep_out) = match hashed {
            Some(ctx) => ctx.expand_list(&names),
            None => (names, false),
        };
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(
            &vals,
            if keep_out {
                ParamOptions::read_by_index()
            } else {
                ParamOptions::plain()
            },
        );
    }
    if let Some(ex) = extract_opt_string_vec(body, "excludedSpanNames").filter(|v| !v.is_empty()) {
        let (vals, keep_out) = match hashed {
            Some(ctx) => ctx.expand_list(&ex),
            None => (ex, false),
        };
        stmt.push_sql(" AND name NOT IN ");
        stmt.push_text_array_param(
            &vals,
            if keep_out {
                ParamOptions::read_by_index()
            } else {
                ParamOptions::plain()
            },
        );
    }
    // A name holds each of these texts. They are searched as they were typed, spaces and all, as
    // the list of spans searches them.
    let texts = extract_opt_string_vec(body, "spanNameSearches").unwrap_or_default();
    for text in texts.iter().take(10).filter(|s| !s.trim().is_empty()) {
        let searches = filters.searches_for(text);
        searches.push_sql(" AND ");
        append_ilike_with_hashed(searches, "name", text, hashed);
    }
    if let Some(s) = body
        .get("nameSearchText")
        .or_else(|| body.get("spanName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let searches = filters.searches_for(s);
        searches.push_sql(" AND ");
        append_ilike_with_hashed(searches, "name", s, hashed);
    }
    if let Some(s) = body
        .get("statusMessageSearchText")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let searches = filters.searches_for(s);
        searches.push_sql(" AND ");
        append_ilike_with_hashed(searches, "statusMessage", s, hashed);
    }
    let stmt = &mut filters.values;
    if let Some(msgs) = extract_opt_string_vec(body, "statusMessages").filter(|v| !v.is_empty()) {
        let (vals, keep_out) = match hashed {
            Some(ctx) => ctx.expand_list(&msgs),
            None => (msgs, false),
        };
        stmt.push_sql(" AND statusMessage IN ");
        stmt.push_text_array_param(
            &vals,
            if keep_out {
                ParamOptions::read_by_index()
            } else {
                ParamOptions::plain()
            },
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
    // What a saved view may still hold: the same as a `Search` among the attributes.
    if let Some(texts) = body.get("attributeSearches").and_then(Value::as_object) {
        for (key, text) in texts {
            if text.as_str().is_none_or(|text| text.trim().is_empty()) {
                continue;
            }
            validate_attribute_key(key)?;
            let search = json!({ "_type": "Search", "value": text });
            let bound = hashed.map(|ctx| ctx.bind_serialized_value(&search));
            let search = bound.as_ref().unwrap_or(&search);
            append_attribute_operator_filter(&mut filters.searches, key, search)?;
        }
    }
    Ok(())
}

/// Appends all Exception viewer filter predicates (`exceptionTypes`, `excludedExceptionTypes`,
/// `environments`, `excludedEnvironments`, `fingerprints`, `traceIds`, `escaped`, `messageSearchText`).
pub(super) fn append_exception_filters(
    filters: &mut Filters,
    body: &Map<String, Value>,
    hashed: Option<&HashedAddressContext>,
) {
    let stmt = &mut filters.values;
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
    if let Some(escaped) = body.get("escaped").and_then(Value::as_bool) {
        stmt.push_sql(if escaped {
            " AND escaped = true"
        } else {
            " AND (escaped = false OR isNull(escaped))"
        });
    } else if body.get("unhandledOnly").and_then(Value::as_bool) == Some(true) {
        stmt.push_sql(" AND escaped = true");
    }
    if let Some(msg) = body
        .get("messageSearchText")
        .or_else(|| body.get("message"))
        .or_else(|| body.get("messageContains"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let searches = filters.searches_for(msg);
        searches.push_sql(" AND ");
        append_ilike_with_hashed(searches, "message", msg, hashed);
    }
}

/// The metrics that `body` names, each by the name it is stored under.
pub(super) fn metric_names_of(body: &Map<String, Value>) -> Vec<String> {
    let names = extract_opt_string_vec(body, "metricNames").unwrap_or_default();
    names.iter().map(|name| stored_metric_name(name)).collect()
}

pub(super) fn append_metric_filters(stmt: &mut Statement, body: &Map<String, Value>) {
    let names = metric_names_of(body);
    if !names.is_empty() {
        stmt.push_sql(" AND name IN ");
        stmt.push_text_array_param(&names, ParamOptions::plain());
    }
}

pub(super) fn append_originals_only(stmt: &mut Statement, sig: SignalSpec) {
    if sig.table == SIG_EXCEPTION.table {
        stmt.push_sql(" AND duplicateOf = ''");
    }
}

pub(super) fn append_signal_filters(
    filters: &mut Filters,
    sig: SignalSpec,
    body: &Map<String, Value>,
    hashed: Option<&HashedAddressContext>,
) -> Result<(), AnalyticsApiError> {
    match sig.table {
        "LogItemV3" => append_log_filters(filters, body, hashed),
        "SpanItemV3" => append_trace_filters(filters, body, hashed)?,
        "ExceptionItemV3" => append_exception_filters(filters, body, hashed),
        "MetricItemV3" => append_metric_filters(&mut filters.values, body),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bars_of_a_day_follow_the_time_zone_a_chart_names() -> Result<(), AnalyticsApiError> {
        let zone_of = |timezone: Value, minutes: u64| {
            let body = Map::from_iter([("timezone".to_string(), timezone)]);
            bucket_timezone(&body, minutes)
        };
        for (minutes, followed) in [
            (60, None),
            (1440, Some("Canada/Newfoundland")),
            (2880, None),
        ] {
            let zone = zone_of(json!("canada/newfoundland"), minutes)?;
            assert_eq!(zone.as_deref(), followed, "{minutes}");
            assert_eq!(zone_of(Value::Null, minutes)?, None);
            for none in [json!("America/Nowhere"), json!(""), json!(5)] {
                let refused = zone_of(none.clone(), minutes);
                let is_refused = matches!(refused, Err(AnalyticsApiError::BadData(_)));
                assert!(is_refused, "{none} {minutes}");
            }
        }
        assert_eq!(bucket_timezone(&Map::new(), 1440)?, None);
        Ok(())
    }

    #[test]
    fn bucket_resolution_and_signal_filter_builders_cover_all_branches() {
        let base = Utc::now();
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::minutes(30), None),
            1
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::hours(4), None),
            5
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::hours(20), None),
            15
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::days(5), None),
            60
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::days(20), None),
            360
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::days(60), None),
            1440
        );
        assert_eq!(
            compute_bucket_minutes(base, base + ChronoDuration::hours(1), Some(99_999)),
            30 * 1440
        );

        assert!(bucket_sql_expr("time", 1440, Some("UTC")).contains("toStartOfDay"));
        assert!(bucket_sql_expr("time", 15, Some("UTC")).contains("toStartOfInterval"));

        // Log filters
        let mut log_stmt = Filters::default();
        let log_body: Map<String, Value> = json!({
            "severityTexts": ["ERROR"],
            "excludedSeverityTexts": ["DEBUG"],
            "bodySearchText": "timeout",
            "traceIds": ["t1"],
            "spanIds": ["s1"],
            "sessionIds": ["sess1"]
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(append_signal_filters(&mut log_stmt, SIG_LOG, &log_body, None).is_ok());

        // Trace filters (every clause)
        let mut trace_stmt = Filters::default();
        let trace_body: Map<String, Value> = json!({
            "statusCodes": ["ERROR"],
            "excludedStatusCodes": ["OK"],
            "spanKinds": ["SERVER"],
            "excludedSpanKinds": ["INTERNAL"],
            "spanNames": ["GET /api"],
            "excludedSpanNames": ["health"],
            "spanNameSearches": ["checkout", "pay"],
            "nameSearchText": "order",
            "statusMessageSearchText": "boom",
            "statusMessages": ["err"],
            "traceIds": ["t1"],
            "spanIds": ["s1"],
            "hasException": true,
            "rootOnly": true,
            "entryOnly": true,
            "minDurationNano": 10,
            "atLeastDurationNano": 20,
            "maxDurationNano": 1000,
            "atMostDurationNano": 900,
            "exactDurationNano": 500,
            "minimumDurationInMs": 1.5,
            "attributeSearches": { "http.route": "/orders", "empty": "  " }
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(append_signal_filters(&mut trace_stmt, SIG_TRACE, &trace_body, None).is_ok());
        let mut trace_false = Filters::default();
        let trace_body_false: Map<String, Value> = json!({ "hasException": false })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(
            append_signal_filters(&mut trace_false, SIG_TRACE, &trace_body_false, None).is_ok()
        );

        // Exception filters
        let mut exc_stmt = Filters::default();
        let exc_body: Map<String, Value> = json!({
            "exceptionTypes": ["TypeError"],
            "excludedExceptionTypes": ["Warn"],
            "environments": ["prod"],
            "excludedEnvironments": ["dev"],
            "fingerprints": ["fp1"],
            "traceIds": ["t1"],
            "escaped": false,
            "messageSearchText": "null"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(append_signal_filters(&mut exc_stmt, SIG_EXCEPTION, &exc_body, None).is_ok());
        append_originals_only(&mut exc_stmt.values, SIG_EXCEPTION);

        // Metric filters
        let mut met_stmt = Filters::default();
        let met_body: Map<String, Value> = json!({ "metricNames": ["cpu.usage"] })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(append_signal_filters(&mut met_stmt, SIG_METRIC, &met_body, None).is_ok());

        // A search comes before the attributes if it is found fast, and else after them.
        for (filters, fast, others) in [
            (log_stmt, 1, 0),
            (trace_stmt, 4, 1),
            (exc_stmt, 1, 0),
            (met_stmt, 0, 0),
        ] {
            let searches = filters
                .in_order()
                .map(|part| part.sql.matches("ILIKE").count());
            assert_eq!(searches, [0, fast, 0, others]);
        }
        let mut slow = Filters::default();
        let of_a_line = json!({ "body": "=".repeat(80) });
        append_log_filters(
            &mut slow,
            of_a_line.as_object().unwrap_or(&Map::new()),
            None,
        );
        assert!(slow.fast_searches.is_empty());
        assert!(slow.searches.sql.contains("ILIKE"));
    }

    #[test]
    fn bind_serialized_value_expands_wildcard_and_respects_pattern_cap() {
        let ctx = HashedAddressContext::new("proj-1", "primary-secret", Some("previous-secret"));

        // Single Wildcard string containing a public IP expands to raw + hashed forms.
        let single = json!({ "_type": "Wildcard", "value": "203.0.113.7*" });
        let bound_single = ctx.bind_serialized_value(&single);
        assert_eq!(bound_single["_type"], "Wildcard");
        let single_vals = bound_single["value"].as_array();
        assert!(
            single_vals.is_some_and(|arr| arr.len() >= 2 && arr[0] == json!("203.0.113.7*")),
            "{bound_single}"
        );

        // Array NotWildcard expands each string with hashed forms.
        let multi = json!({
            "_type": "NotWildcard",
            "value": ["*203.0.113.8*", "no-ip-here*"]
        });
        let bound_multi = ctx.bind_serialized_value(&multi);
        assert_eq!(bound_multi["_type"], "NotWildcard");
        assert!(
            bound_multi["value"]
                .as_array()
                .is_some_and(|arr| arr.len() > 2),
            "{bound_multi}"
        );

        // Non-string/non-array value is returned unchanged.
        let non_str = json!({ "_type": "Wildcard", "value": 42 });
        assert_eq!(ctx.bind_serialized_value(&non_str), non_str);

        // Exceeding MAX_WILDCARD_PATTERNS leaves the original filter unchanged.
        let many: Vec<Value> = (0..MAX_WILDCARD_PATTERNS)
            .map(|i| Value::String(format!("203.0.113.{}*", (i % 200) + 1)))
            .collect();
        let over_cap = json!({ "_type": "Wildcard", "value": many });
        assert_eq!(ctx.bind_serialized_value(&over_cap), over_cap);
    }

    /// `#21753`: unreadable dates and wrong-typed filters return 400 naming the field, while
    /// non-empty lists containing only empty strings stay as filters matching nothing.
    #[test]
    fn unreadable_dates_and_wrong_typed_filters_are_rejected_and_empty_string_lists_kept() {
        let obj = |v: Value| v.as_object().cloned().unwrap_or_default();

        // Unreadable date names the field.
        let bad_start = obj(json!({ "startTime": "yesterday" }));
        assert!(matches!(
            parse_opt_body_datetime(&bad_start, &["startTime"]),
            Err(AnalyticsApiError::BadData(msg)) if msg.contains("startTime")
        ));
        // Valid Node formats parse cleanly.
        let colonless = obj(json!({ "startTime": "2026-12-28T05:29:00+0200" }));
        assert!(parse_opt_body_datetime(&colonless, &["startTime"]).is_ok_and(|dt| dt.is_some()));

        // Wrong-typed filters are rejected with 400 naming the field.
        for (body, expected_field) in [
            (json!({ "severityTexts": "Error" }), "severityTexts"),
            (json!({ "serviceIds": "svc-1" }), "serviceIds"),
            (json!({ "serviceIds": [123] }), "serviceIds"),
            (json!({ "bodySearchText": 5 }), "bodySearchText"),
            (json!({ "bodySearchText": ["timeout"] }), "bodySearchText"),
            (
                json!({ "attributes": [{"key": "http.method", "value": "GET"}] }),
                "attributes",
            ),
        ] {
            let map = obj(body);
            assert!(
                matches!(
                    validate_signal_filter_types(&map),
                    Err(AnalyticsApiError::BadData(msg)) if msg.contains(expected_field)
                ),
                "expected BadData naming {expected_field}"
            );
        }

        // Empty array `[]` is no filter, whereas `[""]` stays as `[""]` so it matches nothing.
        let empty_arr = obj(json!({ "severityTexts": [] }));
        assert_eq!(
            extract_opt_string_vec(&empty_arr, "severityTexts"),
            Some(Vec::new())
        );
        let blank_arr = obj(json!({ "severityTexts": [""], "serviceIds": [""] }));
        assert!(validate_signal_filter_types(&blank_arr).is_ok());
        assert_eq!(
            extract_opt_string_vec(&blank_arr, "severityTexts"),
            Some(vec![String::new()])
        );
        assert_eq!(
            extract_opt_string_vec(&blank_arr, "serviceIds"),
            Some(vec![String::new()])
        );

        // `#21760`: day buckets convert local midnight back to a UTC instant.
        assert_eq!(
            bucket_sql_expr("time", 1440, Some("America/New_York")),
            "toTimeZone(toDateTime(toStartOfDay(time, 'America/New_York'), 'America/New_York'), 'UTC')"
        );
        // Whatever the zone is called, it stays one literal.
        assert_eq!(
            bucket_sql_expr("time", 1440, Some(r"Etc\'UTC\")),
            r"toTimeZone(toDateTime(toStartOfDay(time, 'Etc\\\'UTC\\'), 'Etc\\\'UTC\\'), 'UTC')"
        );
    }
}
