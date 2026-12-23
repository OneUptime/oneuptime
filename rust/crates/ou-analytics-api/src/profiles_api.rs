//! Continuous Profiling read endpoints (`/telemetry/profiles/*`), matching Node's
//! `ProfileAggregationService.ts` and `TelemetryAPI.ts`:
//! - `POST /telemetry/profiles/flamegraph`
//! - `POST /telemetry/profiles/function-list`
//! - `POST /telemetry/profiles/service-hot-spots`
//! - `POST /telemetry/profiles/service-activity`
//! - `POST /telemetry/profiles/diff-flamegraph`
//! - `POST /telemetry/profiles/function-focus`
//! - `POST /telemetry/profiles/breakdown`
//! - `POST /telemetry/profiles/function-comparison`
//! - `POST /telemetry/profiles/profile-types`
//! - `POST /telemetry/profiles/monitor-preview`
//! - `POST /telemetry/profiles/trace-presence`
//!
//! Hydrates frameless `ProfileSampleItemV3` rows from `ProfileStackV1` via
//! [`crate::pprof::hydrate_profile_sample_rows`] and parses `"function@file:line"` frames
//! (leaf-first in storage, root-first in flamegraphs) via [`crate::pprof::parse_frame`].

use crate::caller::RequestCaller;
use crate::pprof::{hydrate_profile_sample_rows, parse_frame};
use crate::scope::{TelemetryReadScope, TelemetryServiceFilter};
use crate::telemetry_api::{
    authorize_guarded_read, extract_opt_string_vec, json_to_u64, validate_attribute_key,
};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, parse_datetime_value, rows_with_attribute, ChParamType,
    ParamOptions, QuerySettings, Statement,
};
use ou_telemetry::profile_frames::{frame_origin, FrameOrigin};
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Maximum distinct stacktrace groups fetched per profile aggregation query.
const MAX_STACK_GROUPS: usize = 5000;
/// Maximum services compared in `/telemetry/profiles/service-hot-spots`.
const MAX_HOT_SPOT_SERVICES: usize = 6;

#[derive(Debug, Clone)]
struct HydratedStackGroup {
    /// Root-first frames: `(function_name, file_name, line_number, frame_type)`.
    frames_root_first: Vec<(String, String, i64, String)>,
    total_value: u64,
    sample_count: u64,
}

#[derive(Debug, Default)]
struct FlameNodeBuilder {
    function_name: String,
    file_name: String,
    line_number: i64,
    frame_type: String,
    self_value: u64,
    total_value: u64,
    children: BTreeMap<(String, String, i64), FlameNodeBuilder>,
}

impl FlameNodeBuilder {
    fn root() -> Self {
        Self {
            function_name: "root".to_string(),
            file_name: String::new(),
            line_number: 0,
            frame_type: String::new(),
            self_value: 0,
            total_value: 0,
            children: BTreeMap::new(),
        }
    }

    fn insert_stack(&mut self, frames: &[(String, String, i64, String)], value: u64) {
        self.total_value = self.total_value.saturating_add(value);
        if frames.is_empty() {
            self.self_value = self.self_value.saturating_add(value);
            return;
        }
        let mut cursor = self;
        for (idx, (func, file, line, ftype)) in frames.iter().enumerate() {
            let key = (func.clone(), file.clone(), *line);
            let child = cursor.children.entry(key).or_insert_with(|| Self {
                function_name: func.clone(),
                file_name: file.clone(),
                line_number: *line,
                frame_type: ftype.clone(),
                self_value: 0,
                total_value: 0,
                children: BTreeMap::new(),
            });
            child.total_value = child.total_value.saturating_add(value);
            if idx + 1 == frames.len() {
                child.self_value = child.self_value.saturating_add(value);
            }
            cursor = child;
        }
    }

    fn to_json(&self) -> Value {
        let mut kids: Vec<&FlameNodeBuilder> = self.children.values().collect();
        kids.sort_by(|a, b| {
            b.total_value
                .cmp(&a.total_value)
                .then_with(|| a.function_name.cmp(&b.function_name))
        });
        json!({
            "functionName": self.function_name,
            "fileName": self.file_name,
            "lineNumber": self.line_number,
            "selfValue": self.self_value,
            "totalValue": self.total_value,
            "children": kids.into_iter().map(Self::to_json).collect::<Vec<_>>(),
            "frameType": self.frame_type,
        })
    }
}

#[derive(Debug, Default)]
struct DiffNodeBuilder {
    function_name: String,
    file_name: String,
    line_number: i64,
    frame_type: String,
    baseline_value: u64,
    comparison_value: u64,
    self_baseline_value: u64,
    self_comparison_value: u64,
    children: BTreeMap<(String, String, i64), DiffNodeBuilder>,
}

impl DiffNodeBuilder {
    fn root() -> Self {
        Self {
            function_name: "root".to_string(),
            ..Self::default()
        }
    }

    fn insert_stack(
        &mut self,
        frames: &[(String, String, i64, String)],
        value: u64,
        is_comparison: bool,
    ) {
        if is_comparison {
            self.comparison_value = self.comparison_value.saturating_add(value);
        } else {
            self.baseline_value = self.baseline_value.saturating_add(value);
        }
        if frames.is_empty() {
            if is_comparison {
                self.self_comparison_value = self.self_comparison_value.saturating_add(value);
            } else {
                self.self_baseline_value = self.self_baseline_value.saturating_add(value);
            }
            return;
        }
        let mut cursor = self;
        for (idx, (func, file, line, ftype)) in frames.iter().enumerate() {
            let key = (func.clone(), file.clone(), *line);
            let child = cursor.children.entry(key).or_insert_with(|| Self {
                function_name: func.clone(),
                file_name: file.clone(),
                line_number: *line,
                frame_type: ftype.clone(),
                ..Self::default()
            });
            if is_comparison {
                child.comparison_value = child.comparison_value.saturating_add(value);
                if idx + 1 == frames.len() {
                    child.self_comparison_value = child.self_comparison_value.saturating_add(value);
                }
            } else {
                child.baseline_value = child.baseline_value.saturating_add(value);
                if idx + 1 == frames.len() {
                    child.self_baseline_value = child.self_baseline_value.saturating_add(value);
                }
            }
            cursor = child;
        }
    }

    fn to_json(&self) -> Value {
        let delta = (self.comparison_value as i64) - (self.baseline_value as i64);
        let delta_percent = if self.baseline_value == 0 {
            if self.comparison_value == 0 {
                0.0
            } else {
                100.0
            }
        } else {
            ((delta as f64) / (self.baseline_value as f64)) * 100.0
        };
        let self_delta = (self.self_comparison_value as i64) - (self.self_baseline_value as i64);
        let mut kids: Vec<&DiffNodeBuilder> = self.children.values().collect();
        kids.sort_by(|a, b| {
            let a_max = a.comparison_value.max(a.baseline_value);
            let b_max = b.comparison_value.max(b.baseline_value);
            b_max
                .cmp(&a_max)
                .then_with(|| a.function_name.cmp(&b.function_name))
        });
        json!({
            "functionName": self.function_name,
            "fileName": self.file_name,
            "lineNumber": self.line_number,
            "baselineValue": self.baseline_value,
            "comparisonValue": self.comparison_value,
            "delta": delta,
            "deltaPercent": (delta_percent * 100.0).round() / 100.0,
            "selfBaselineValue": self.self_baseline_value,
            "selfComparisonValue": self.self_comparison_value,
            "selfDelta": self_delta,
            "children": kids.into_iter().map(Self::to_json).collect::<Vec<_>>(),
            "frameType": self.frame_type,
        })
    }
}

#[derive(Debug, Clone)]
struct FunctionAggregate {
    function_name: String,
    file_name: String,
    line_number: i64,
    frame_type: String,
    self_value: u64,
    total_value: u64,
    sample_count: u64,
    own_value: u64,
}

fn extract_profile_types(body: &Map<String, Value>) -> Vec<String> {
    let mut out = extract_opt_string_vec(body, "profileTypes").unwrap_or_default();
    if let Some(single) = body
        .get("profileType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !out.iter().any(|p| p == single) {
            out.push(single.to_string());
        }
    }
    out
}

fn opt_non_empty_str(body: &Map<String, Value>, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn opt_datetime(body: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    body.get(key).and_then(|v| parse_datetime_value(v).ok())
}

struct SampleQueryFilter<'a> {
    project_id: &'a str,
    service_filter: &'a TelemetryServiceFilter,
    profile_id: Option<&'a str>,
    trace_id: Option<&'a str>,
    span_ids: &'a [String],
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
    profile_types: &'a [String],
}

async fn fetch_hydrated_stack_groups(
    state: &AnalyticsApiState,
    filter: &SampleQueryFilter<'_>,
) -> Result<(Vec<HydratedStackGroup>, u64, u64, bool), AnalyticsApiError> {
    let mut stmt = Statement::from_sql(
        "SELECT stacktraceHash, any(stacktrace) AS stacktrace, \
         any(frameTypes) AS frameTypes, sum(value) AS totalValue, count() AS sampleCount FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, filter.project_id.to_string());
    if let Some(start) = filter.start {
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    }
    if let Some(end) = filter.end {
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    }
    stmt.push_sql(" AND retentionDate >= now()");
    filter
        .service_filter
        .append_to_statement(&mut stmt, "primaryEntityId");
    if let Some(pid) = filter.profile_id {
        stmt.push_sql(" AND profileId = ");
        stmt.push_text_param(pid, ParamOptions::plain());
    }
    if let Some(tid) = filter.trace_id {
        stmt.push_sql(" AND traceId = ");
        stmt.push_text_param(tid, ParamOptions::plain());
    }
    if !filter.span_ids.is_empty() {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(filter.span_ids, ParamOptions::plain());
    }
    if !filter.profile_types.is_empty() {
        stmt.push_sql(" AND profileType IN ");
        stmt.push_text_array_param(filter.profile_types, ParamOptions::plain());
    }
    stmt.push_sql(&format!(
        " GROUP BY stacktraceHash ORDER BY totalValue DESC LIMIT {}",
        MAX_STACK_GROUPS + 1
    ));

    let mut rows = state
        .client
        .query_statement_json_values(
            &stmt,
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    let truncated = rows.len() > MAX_STACK_GROUPS;
    if truncated {
        rows.truncate(MAX_STACK_GROUPS);
    }

    // Hydrate frameless samples from `ProfileStackV1`.
    hydrate_profile_sample_rows(&state.client, Some(filter.project_id), &mut rows).await;

    let mut groups = Vec::with_capacity(rows.len());
    let mut window_total: u64 = 0;
    let mut window_sample_count: u64 = 0;

    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let total_value = json_to_u64(obj.get("totalValue"));
        let sample_count = json_to_u64(obj.get("sampleCount"));
        window_total = window_total.saturating_add(total_value);
        window_sample_count = window_sample_count.saturating_add(sample_count);

        let raw_frames: Vec<&str> = obj
            .get("stacktrace")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let raw_types: Vec<&str> = obj
            .get("frameTypes")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        // Storage order is leaf-first; reverse so flamegraphs build root-first.
        let mut root_first = Vec::with_capacity(raw_frames.len());
        for idx in (0..raw_frames.len()).rev() {
            let parsed = parse_frame(raw_frames[idx]);
            let ftype = raw_types.get(idx).copied().unwrap_or("").to_string();
            root_first.push((
                parsed.function_name,
                parsed.file_name,
                parsed.line_number,
                ftype,
            ));
        }

        groups.push(HydratedStackGroup {
            frames_root_first: root_first,
            total_value,
            sample_count,
        });
    }

    Ok((groups, window_total, window_sample_count, truncated))
}

/// The functions of the stacks, each with the time in its own code, in it and all it calls, and
/// in its own-code time (`buildFunctionList`): one entry for a function of a file, whatever
/// lines it was seen at, with the line it was first seen at.
fn aggregate_functions(groups: &[HydratedStackGroup]) -> Vec<FunctionAggregate> {
    let mut order: HashMap<(String, String), usize> = HashMap::new();
    let mut functions: Vec<FunctionAggregate> = Vec::new();
    for group in groups {
        let mut seen_in_stack: HashSet<usize> = HashSet::new();
        // A stack's own-code time goes to the own function nearest its leaf.
        let mut is_own_code_counted = false;
        for (depth, (function, file, line, frame_type)) in
            group.frames_root_first.iter().rev().enumerate()
        {
            let at = *order
                .entry((function.clone(), file.clone()))
                .or_insert_with(|| {
                    functions.push(FunctionAggregate {
                        function_name: function.clone(),
                        file_name: file.clone(),
                        line_number: *line,
                        frame_type: frame_type.clone(),
                        self_value: 0,
                        total_value: 0,
                        sample_count: 0,
                        own_value: 0,
                    });
                    functions.len() - 1
                });
            let entry = &mut functions[at];
            if !is_own_code_counted && frame_origin(file, function, frame_type) == FrameOrigin::Own
            {
                entry.own_value = entry.own_value.saturating_add(group.total_value);
                is_own_code_counted = true;
            }
            if seen_in_stack.insert(at) {
                entry.total_value = entry.total_value.saturating_add(group.total_value);
                entry.sample_count = entry.sample_count.saturating_add(group.sample_count);
            }
            if depth == 0 {
                entry.self_value = entry.self_value.saturating_add(group.total_value);
            }
        }
    }
    functions
}

fn sort_functions(funcs: &mut [FunctionAggregate], sort_by: &str) {
    funcs.sort_by(|a, b| {
        let ord = match sort_by {
            "totalValue" => b.total_value.cmp(&a.total_value),
            "sampleCount" => b.sample_count.cmp(&a.sample_count),
            "ownValue" => b.own_value.cmp(&a.own_value),
            _ => b.self_value.cmp(&a.self_value),
        };
        ord.then_with(|| b.total_value.cmp(&a.total_value))
            .then_with(|| a.function_name.cmp(&b.function_name))
    });
}

fn function_agg_to_json(f: &FunctionAggregate) -> Value {
    json!({
        "functionName": f.function_name,
        "fileName": f.file_name,
        "lineNumber": f.line_number,
        "selfValue": f.self_value,
        "totalValue": f.total_value,
        "sampleCount": f.sample_count,
        "frameType": f.frame_type,
        "ownValue": f.own_value,
    })
}

type OptTimeWindow = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

fn resolve_sample_window(
    body: &Map<String, Value>,
    profile_id: Option<&str>,
    trace_id: Option<&str>,
    require_anchor: bool,
) -> Result<OptTimeWindow, AnalyticsApiError> {
    let start_opt = opt_datetime(body, "startTime");
    let end_opt = opt_datetime(body, "endTime");
    if require_anchor && profile_id.is_none() && trace_id.is_none() && start_opt.is_none() {
        return Err(AnalyticsApiError::BadData(
            "One of profileId, traceId, or startTime is required".to_string(),
        ));
    }
    if profile_id.is_none() && trace_id.is_none() {
        let now = Utc::now();
        let end = end_opt.unwrap_or(now);
        let start = start_opt.unwrap_or_else(|| end - ChronoDuration::hours(1));
        Ok((Some(start), Some(end)))
    } else {
        Ok((start_opt, end_opt))
    }
}

/// `POST /telemetry/profiles/flamegraph`
pub async fn profiles_flamegraph(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let profile_id = opt_non_empty_str(&body, "profileId");
    let trace_id = opt_non_empty_str(&body, "traceId");
    let span_ids = extract_opt_string_vec(&body, "spanIds").unwrap_or_default();
    let profile_types = extract_profile_types(&body);
    let (start, end) =
        resolve_sample_window(&body, profile_id.as_deref(), trace_id.as_deref(), false)?;
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let (groups, _, _, truncated) = fetch_hydrated_stack_groups(
        &st,
        &SampleQueryFilter {
            project_id: &project_id,
            service_filter: &service_filter,
            profile_id: profile_id.as_deref(),
            trace_id: trace_id.as_deref(),
            span_ids: &span_ids,
            start,
            end,
            profile_types: &profile_types,
        },
    )
    .await?;

    let mut root = FlameNodeBuilder::root();
    for grp in &groups {
        root.insert_stack(&grp.frames_root_first, grp.total_value);
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "flamegraph": root.to_json(),
            "truncated": truncated,
        })),
    )
        .into_response())
}

/// `POST /telemetry/profiles/function-list`
pub async fn profiles_function_list(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let list = function_list_of(&st, &project_id, &scope, &raw_body, FUNCTION_LIST_LIMIT).await?;
    Ok((StatusCode::OK, Json(list)).into_response())
}

/// The most functions `POST /telemetry/profiles/function-list` answers with.
const FUNCTION_LIST_LIMIT: u64 = 500;

/// What `POST /telemetry/profiles/function-list` answers for a caller held to the profiles' read
/// scope in `project_id`, with at most `max_limit` functions.
pub(crate) async fn function_list_of(
    st: &AnalyticsApiState,
    project_id: &str,
    scope: &TelemetryReadScope,
    raw_body: &Value,
    max_limit: u64,
) -> Result<Value, AnalyticsApiError> {
    let safe = copy_safe_json_value(raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let profile_id = opt_non_empty_str(&body, "profileId");
    let trace_id = opt_non_empty_str(&body, "traceId");
    let span_ids = extract_opt_string_vec(&body, "spanIds").unwrap_or_default();
    let profile_types = extract_profile_types(&body);
    let (start, end) =
        resolve_sample_window(&body, profile_id.as_deref(), trace_id.as_deref(), false)?;
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());
    let sort_by = body
        .get("sortBy")
        .and_then(Value::as_str)
        .unwrap_or("selfValue");
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, max_limit.max(1)) as usize;

    let (groups, window_total, window_sample_count, truncated) = fetch_hydrated_stack_groups(
        st,
        &SampleQueryFilter {
            project_id,
            service_filter: &service_filter,
            profile_id: profile_id.as_deref(),
            trace_id: trace_id.as_deref(),
            span_ids: &span_ids,
            start,
            end,
            profile_types: &profile_types,
        },
    )
    .await?;

    let mut funcs = aggregate_functions(&groups);
    sort_functions(&mut funcs, sort_by);
    funcs.truncate(limit);

    Ok(json!({
        "functions": funcs.iter().map(function_agg_to_json).collect::<Vec<_>>(),
        "windowTotal": window_total,
        "windowSampleCount": window_sample_count,
        "truncated": truncated,
    }))
}

/// `POST /telemetry/profiles/service-hot-spots`
pub async fn profiles_service_hot_spots(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let requested = extract_opt_string_vec(&body, "serviceIds").unwrap_or_default();
    let mut unique_services = Vec::new();
    for s in requested {
        if !unique_services.contains(&s) {
            unique_services.push(s);
        }
    }
    if unique_services.len() > MAX_HOT_SPOT_SERVICES {
        return Err(AnalyticsApiError::BadData(format!(
            "serviceIds cannot exceed {MAX_HOT_SPOT_SERVICES} services"
        )));
    }

    let now = Utc::now();
    let end = opt_datetime(&body, "endTime").unwrap_or(now);
    let start = opt_datetime(&body, "startTime").unwrap_or_else(|| end - ChronoDuration::hours(1));
    let profile_types = extract_profile_types(&body);

    let mut services_out = Vec::with_capacity(unique_services.len());
    for svc_id in &unique_services {
        let svc_filter = scope.to_service_filter(Some(std::slice::from_ref(svc_id)), None);
        if svc_filter.denies_all() {
            services_out.push(json!({
                "serviceId": svc_id,
                "functions": [],
                "windowTotal": 0,
                "windowSampleCount": 0,
                "truncated": false,
            }));
            continue;
        }
        let (groups, window_total, window_sample_count, truncated) = fetch_hydrated_stack_groups(
            &st,
            &SampleQueryFilter {
                project_id: &project_id,
                service_filter: &svc_filter,
                profile_id: None,
                trace_id: None,
                span_ids: &[],
                start: Some(start),
                end: Some(end),
                profile_types: &profile_types,
            },
        )
        .await?;
        let mut funcs = aggregate_functions(&groups);
        sort_functions(&mut funcs, "selfValue");
        funcs.truncate(10);
        services_out.push(json!({
            "serviceId": svc_id,
            "functions": funcs.iter().map(function_agg_to_json).collect::<Vec<_>>(),
            "windowTotal": window_total,
            "windowSampleCount": window_sample_count,
            "truncated": truncated,
        }));
    }

    Ok((StatusCode::OK, Json(json!({ "services": services_out }))).into_response())
}

/// `POST /telemetry/profiles/service-activity`
pub async fn profiles_service_activity(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(&h, Some(&raw_body), "ProfileItemV3", "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let now = Utc::now();
    let end = opt_datetime(&body, "endTime").unwrap_or(now);
    let start = opt_datetime(&body, "startTime").unwrap_or_else(|| end - ChronoDuration::hours(1));
    let profile_types = extract_profile_types(&body);
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let mut stmt = Statement::from_sql(
        "SELECT primaryEntityId, coalesce(any(primaryEntityType), '') AS primaryEntityType, \
         sum(sampleCount) AS sampleCount, count() AS profileCount, \
         sum(durationNano) AS totalValue FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if !profile_types.is_empty() {
        stmt.push_sql(" AND profileType IN ");
        stmt.push_text_array_param(&profile_types, ParamOptions::plain());
    }
    stmt.push_sql(" GROUP BY primaryEntityId ORDER BY sampleCount DESC LIMIT 200");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let activity: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            json!({
                "primaryEntityId": o.get("primaryEntityId").and_then(Value::as_str).unwrap_or(""),
                "primaryEntityType": o.get("primaryEntityType").and_then(Value::as_str).unwrap_or(""),
                "sampleCount": json_to_u64(o.get("sampleCount")),
                "profileCount": json_to_u64(o.get("profileCount")),
                "totalValue": json_to_u64(o.get("totalValue")),
            })
        })
        .collect();

    Ok((StatusCode::OK, Json(json!({ "activity": activity }))).into_response())
}

/// `POST /telemetry/profiles/diff-flamegraph`
pub async fn profiles_diff_flamegraph(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let now = Utc::now();
    let baseline_end = opt_datetime(&body, "baselineEndTime")
        .or_else(|| opt_datetime(&body, "endTime"))
        .unwrap_or_else(|| now - ChronoDuration::hours(1));
    let baseline_start = opt_datetime(&body, "baselineStartTime")
        .or_else(|| opt_datetime(&body, "startTime"))
        .unwrap_or_else(|| baseline_end - ChronoDuration::hours(1));
    let comparison_end = opt_datetime(&body, "comparisonEndTime")
        .or_else(|| opt_datetime(&body, "endTime"))
        .unwrap_or(now);
    let comparison_start = opt_datetime(&body, "comparisonStartTime")
        .or_else(|| opt_datetime(&body, "startTime"))
        .unwrap_or_else(|| comparison_end - ChronoDuration::hours(1));

    let profile_types = extract_profile_types(&body);
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let (base_groups, _, _, base_trunc) = fetch_hydrated_stack_groups(
        &st,
        &SampleQueryFilter {
            project_id: &project_id,
            service_filter: &service_filter,
            profile_id: None,
            trace_id: None,
            span_ids: &[],
            start: Some(baseline_start),
            end: Some(baseline_end),
            profile_types: &profile_types,
        },
    )
    .await?;

    let (comp_groups, _, _, comp_trunc) = fetch_hydrated_stack_groups(
        &st,
        &SampleQueryFilter {
            project_id: &project_id,
            service_filter: &service_filter,
            profile_id: None,
            trace_id: None,
            span_ids: &[],
            start: Some(comparison_start),
            end: Some(comparison_end),
            profile_types: &profile_types,
        },
    )
    .await?;

    let mut root = DiffNodeBuilder::root();
    for grp in &base_groups {
        root.insert_stack(&grp.frames_root_first, grp.total_value, false);
    }
    for grp in &comp_groups {
        root.insert_stack(&grp.frames_root_first, grp.total_value, true);
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "diffFlamegraph": root.to_json(),
            "truncated": base_trunc || comp_trunc,
        })),
    )
        .into_response())
}

/// `POST /telemetry/profiles/function-focus`
pub async fn profiles_function_focus(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let focus = function_focus_of(&st, &project_id, &scope, &raw_body).await?;
    Ok((StatusCode::OK, Json(focus)).into_response())
}

/// What `POST /telemetry/profiles/function-focus` answers for a caller held to the profiles'
/// read scope in `project_id`.
pub(crate) async fn function_focus_of(
    st: &AnalyticsApiState,
    project_id: &str,
    scope: &TelemetryReadScope,
    raw_body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let safe = copy_safe_json_value(raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let target_fn = opt_non_empty_str(&body, "functionName").unwrap_or_default();
    let target_file = body
        .get("fileName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    let profile_id = opt_non_empty_str(&body, "profileId");
    let trace_id = opt_non_empty_str(&body, "traceId");
    let span_ids = extract_opt_string_vec(&body, "spanIds").unwrap_or_default();
    let profile_types = extract_profile_types(&body);
    let (start, end) =
        resolve_sample_window(&body, profile_id.as_deref(), trace_id.as_deref(), false)?;
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let (groups, window_total, window_sample_count, truncated) = fetch_hydrated_stack_groups(
        st,
        &SampleQueryFilter {
            project_id,
            service_filter: &service_filter,
            profile_id: profile_id.as_deref(),
            trace_id: trace_id.as_deref(),
            span_ids: &span_ids,
            start,
            end,
            profile_types: &profile_types,
        },
    )
    .await?;

    let mut callers = FlameNodeBuilder::root();
    let mut callees = FlameNodeBuilder::root();
    let mut total_value: u64 = 0;
    let mut self_value: u64 = 0;
    let mut sample_count: u64 = 0;
    let mut resolved_file = target_file.clone();
    let mut resolved_line: i64 = 0;

    for grp in &groups {
        let matched_idx = grp.frames_root_first.iter().position(|(f, file, _, _)| {
            !target_fn.is_empty()
                && f == &target_fn
                && (target_file.is_empty() || file == &target_file)
        });
        let Some(pos) = matched_idx else {
            continue;
        };
        let (_, ref matched_file, matched_line, _) = grp.frames_root_first[pos];
        if resolved_file.is_empty() {
            resolved_file = matched_file.clone();
        }
        if resolved_line == 0 {
            resolved_line = matched_line;
        }
        total_value = total_value.saturating_add(grp.total_value);
        sample_count = sample_count.saturating_add(grp.sample_count);
        if pos + 1 == grp.frames_root_first.len() {
            self_value = self_value.saturating_add(grp.total_value);
        }

        // Callers tree walks upward from the focused function toward the root (reversed prefix).
        let caller_chain: Vec<(String, String, i64, String)> =
            grp.frames_root_first[..pos].iter().rev().cloned().collect();
        callers.insert_stack(&caller_chain, grp.total_value);

        // Callees tree walks downward from the focused function toward the leaf.
        let callee_chain = &grp.frames_root_first[pos + 1..];
        callees.insert_stack(callee_chain, grp.total_value);
    }

    Ok(json!({
        "functionName": target_fn,
        "fileName": resolved_file,
        "lineNumber": resolved_line,
        "totalValue": total_value,
        "selfValue": self_value,
        "sampleCount": sample_count,
        "windowTotal": window_total,
        "windowSampleCount": window_sample_count,
        "callers": callers.to_json(),
        "callees": callees.to_json(),
        "truncated": truncated,
    }))
}

/// `POST /telemetry/profiles/breakdown`
pub async fn profiles_breakdown(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(&h, Some(&raw_body), "ProfileItemV3", "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let now = Utc::now();
    let end = opt_datetime(&body, "endTime").unwrap_or(now);
    let start = opt_datetime(&body, "startTime").unwrap_or_else(|| end - ChronoDuration::hours(1));
    let breakdown_by = body
        .get("breakdownBy")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("service");
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200);
    let profile_types = extract_profile_types(&body);
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let mut stmt = Statement::new();
    if breakdown_by == "service" || breakdown_by == "primaryEntityId" {
        stmt.push_sql(
            "SELECT primaryEntityId AS value, sum(sampleCount) AS sampleCount, count() AS profileCount FROM ",
        );
    } else if breakdown_by == "profileType" {
        stmt.push_sql(
            "SELECT profileType AS value, sum(sampleCount) AS sampleCount, count() AS profileCount FROM ",
        );
    } else {
        validate_attribute_key(breakdown_by)?;
        stmt.push_sql("SELECT attributes[");
        stmt.push_text_param(breakdown_by, ParamOptions::plain());
        stmt.push_sql("] AS value, sum(sampleCount) AS sampleCount, count() AS profileCount FROM ");
    }
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");
    if !profile_types.is_empty() {
        stmt.push_sql(" AND profileType IN ");
        stmt.push_text_array_param(&profile_types, ParamOptions::plain());
    }
    if breakdown_by != "service"
        && breakdown_by != "primaryEntityId"
        && breakdown_by != "profileType"
    {
        stmt.push_sql(" AND ");
        stmt.append(&rows_with_attribute(breakdown_by));
    }
    stmt.push_sql(&format!(
        " GROUP BY value ORDER BY sampleCount DESC LIMIT {limit}"
    ));

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut total_sample_count: u64 = 0;
    let parsed_rows: Vec<(String, u64, u64)> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let v = o
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let sc = json_to_u64(o.get("sampleCount"));
            let pc = json_to_u64(o.get("profileCount"));
            total_sample_count = total_sample_count.saturating_add(sc);
            (v, sc, pc)
        })
        .collect();

    let items: Vec<Value> = parsed_rows
        .into_iter()
        .map(|(v, sc, pc)| {
            let share = if total_sample_count > 0 {
                ((sc as f64) / (total_sample_count as f64)) * 100.0
            } else {
                0.0
            };
            json!({
                "value": v,
                "sampleCount": sc,
                "profileCount": pc,
                "share": (share * 100.0).round() / 100.0,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "items": items,
            "totalSampleCount": total_sample_count,
        })),
    )
        .into_response())
}

/// `POST /telemetry/profiles/function-comparison`
pub async fn profiles_function_comparison(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let now = Utc::now();
    let before_end = opt_datetime(&body, "beforeEndTime")
        .or_else(|| opt_datetime(&body, "baselineEndTime"))
        .unwrap_or_else(|| now - ChronoDuration::hours(1));
    let before_start = opt_datetime(&body, "beforeStartTime")
        .or_else(|| opt_datetime(&body, "baselineStartTime"))
        .unwrap_or_else(|| before_end - ChronoDuration::hours(1));
    let after_end = opt_datetime(&body, "afterEndTime")
        .or_else(|| opt_datetime(&body, "comparisonEndTime"))
        .unwrap_or(now);
    let after_start = opt_datetime(&body, "afterStartTime")
        .or_else(|| opt_datetime(&body, "comparisonStartTime"))
        .unwrap_or_else(|| after_end - ChronoDuration::hours(1));

    let profile_types = extract_profile_types(&body);
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;

    let (before_groups, before_total, before_samples, before_trunc) = fetch_hydrated_stack_groups(
        &st,
        &SampleQueryFilter {
            project_id: &project_id,
            service_filter: &service_filter,
            profile_id: None,
            trace_id: None,
            span_ids: &[],
            start: Some(before_start),
            end: Some(before_end),
            profile_types: &profile_types,
        },
    )
    .await?;

    let (after_groups, after_total, after_samples, after_trunc) = fetch_hydrated_stack_groups(
        &st,
        &SampleQueryFilter {
            project_id: &project_id,
            service_filter: &service_filter,
            profile_id: None,
            trace_id: None,
            span_ids: &[],
            start: Some(after_start),
            end: Some(after_end),
            profile_types: &profile_types,
        },
    )
    .await?;

    // A function is the same one in both windows by its name and file: its lines move with every
    // deploy, which is what the two are compared across.
    let by_function =
        |groups: &[HydratedStackGroup]| -> BTreeMap<(String, String), FunctionAggregate> {
            aggregate_functions(groups)
                .into_iter()
                .map(|f| ((f.function_name.clone(), f.file_name.clone()), f))
                .collect()
        };
    let before_map = by_function(&before_groups);
    let after_map = by_function(&after_groups);
    let all_keys: BTreeSet<&(String, String)> = before_map.keys().chain(after_map.keys()).collect();

    let share = |val: u64, total: u64| -> f64 {
        if total == 0 {
            0.0
        } else {
            ((val as f64) / (total as f64)) * 100.0
        }
    };

    let mut changes: Vec<(f64, Value)> = Vec::with_capacity(all_keys.len());
    for key in all_keys {
        let b = before_map.get(key);
        let a = after_map.get(key);
        let frame_type = a.or(b).map(|f| f.frame_type.as_str()).unwrap_or("");
        let line_number = a.or(b).map_or(0, |f| f.line_number);

        let b_self = b.map_or(0, |f| f.self_value);
        let b_tot = b.map_or(0, |f| f.total_value);
        let b_cnt = b.map_or(0, |f| f.sample_count);
        let b_own = b.map_or(0, |f| f.own_value);
        let b_self_sh = share(b_self, before_total);
        let b_tot_sh = share(b_tot, before_total);
        let b_own_sh = share(b_own, before_total);

        let a_self = a.map_or(0, |f| f.self_value);
        let a_tot = a.map_or(0, |f| f.total_value);
        let a_cnt = a.map_or(0, |f| f.sample_count);
        let a_own = a.map_or(0, |f| f.own_value);
        let a_self_sh = share(a_self, after_total);
        let a_tot_sh = share(a_tot, after_total);
        let a_own_sh = share(a_own, after_total);

        let self_change = a_self_sh - b_self_sh;
        let tot_change = a_tot_sh - b_tot_sh;
        let own_change = a_own_sh - b_own_sh;

        let direction = if b.is_none() && a.is_some() {
            "new"
        } else if b.is_some() && a.is_none() {
            "gone"
        } else if self_change > 0.5 {
            "slower"
        } else if self_change < -0.5 {
            "faster"
        } else {
            "same"
        };

        changes.push((
            self_change.abs(),
            json!({
                "functionName": key.0,
                "fileName": key.1,
                "lineNumber": line_number,
                "frameType": frame_type,
                "before": {
                    "selfValue": b_self,
                    "totalValue": b_tot,
                    "sampleCount": b_cnt,
                    "selfShare": (b_self_sh * 100.0).round() / 100.0,
                    "totalShare": (b_tot_sh * 100.0).round() / 100.0,
                    "ownValue": b_own,
                    "ownShare": (b_own_sh * 100.0).round() / 100.0,
                },
                "after": {
                    "selfValue": a_self,
                    "totalValue": a_tot,
                    "sampleCount": a_cnt,
                    "selfShare": (a_self_sh * 100.0).round() / 100.0,
                    "totalShare": (a_tot_sh * 100.0).round() / 100.0,
                    "ownValue": a_own,
                    "ownShare": (a_own_sh * 100.0).round() / 100.0,
                },
                "selfShareChange": (self_change * 100.0).round() / 100.0,
                "totalShareChange": (tot_change * 100.0).round() / 100.0,
                "ownShareChange": (own_change * 100.0).round() / 100.0,
                "direction": direction,
            }),
        ));
    }

    changes.sort_by(|x, y| y.0.partial_cmp(&x.0).unwrap_or(std::cmp::Ordering::Equal));
    changes.truncate(limit);

    Ok((
        StatusCode::OK,
        Json(json!({
            "changes": changes.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            "before": {
                "windowTotal": before_total,
                "windowSampleCount": before_samples,
                "truncated": before_trunc,
            },
            "after": {
                "windowTotal": after_total,
                "windowSampleCount": after_samples,
                "truncated": after_trunc,
            },
            "isFooted": true,
        })),
    )
        .into_response())
}

/// `POST /telemetry/profiles/profile-types`
pub async fn profiles_profile_types(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(&h, Some(&raw_body), "ProfileItemV3", "Invalid Project ID").await?;
    let types = profile_types_of(&st, &project_id, &scope, &raw_body).await?;
    Ok((StatusCode::OK, Json(types)).into_response())
}

/// What `POST /telemetry/profiles/profile-types` answers for a caller held to the profiles' read
/// scope in `project_id`.
pub(crate) async fn profile_types_of(
    st: &AnalyticsApiState,
    project_id: &str,
    scope: &TelemetryReadScope,
    raw_body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let safe = copy_safe_json_value(raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let now = Utc::now();
    let end = opt_datetime(&body, "endTime").unwrap_or(now);
    let start = opt_datetime(&body, "startTime").unwrap_or_else(|| end - ChronoDuration::hours(1));
    let requested = extract_opt_string_vec(&body, "serviceIds");
    let excluded = extract_opt_string_vec(&body, "excludedServiceIds");
    let service_filter = scope.to_service_filter(requested.as_deref(), excluded.as_deref());

    let mut stmt = Statement::from_sql(
        "SELECT profileType, any(unit) AS unit, sum(sampleCount) AS sampleCount, count() AS profileCount FROM ",
    );
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" GROUP BY profileType ORDER BY profileCount DESC LIMIT 100");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let types: Vec<Value> = rows
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let mut item = Map::new();
            item.insert(
                "profileType".into(),
                json!(o.get("profileType").and_then(Value::as_str).unwrap_or("")),
            );
            if let Some(u) = o
                .get("unit")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                item.insert("unit".into(), json!(u));
            }
            item.insert(
                "sampleCount".into(),
                json!(json_to_u64(o.get("sampleCount"))),
            );
            item.insert(
                "profileCount".into(),
                json!(json_to_u64(o.get("profileCount"))),
            );
            Value::Object(item)
        })
        .collect();

    Ok(json!({ "profileTypes": types }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ProfileValueUnit {
    Nanoseconds,
    Bytes,
    Count,
}

fn profile_value_unit(raw_type: &str, declared_unit: Option<&str>) -> ProfileValueUnit {
    match raw_type.trim().to_ascii_lowercase().as_str() {
        "cpu" | "process_cpu" | "cpu_time" | "wall" | "delay" | "lock_time" | "mutex" | "block"
        | "contention" => ProfileValueUnit::Nanoseconds,
        "inuse_space" | "heap" | "space" | "alloc_space" | "alloc_size" => ProfileValueUnit::Bytes,
        "samples" | "inuse_objects" | "objects" | "alloc_objects" | "alloc_samples"
        | "contentions" | "lock_count" | "goroutine" | "goroutines" => ProfileValueUnit::Count,
        _ => match declared_unit
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "nanoseconds" | "nanosecond" | "ns" => ProfileValueUnit::Nanoseconds,
            "bytes" | "byte" => ProfileValueUnit::Bytes,
            _ => ProfileValueUnit::Count,
        },
    }
}

fn unit_preference(unit: ProfileValueUnit) -> u8 {
    match unit {
        ProfileValueUnit::Nanoseconds => 0,
        ProfileValueUnit::Bytes => 1,
        ProfileValueUnit::Count => 2,
    }
}

/// Exact port of Node's `narrowProfileTypesToOneUnit` (`ProfileTypes.ts:395-445`):
/// narrows `types` to the single measurement unit with the most samples in `activity`
/// (breaking ties Nanoseconds > Bytes > Count) so sample counts are never added to nanoseconds.
pub(crate) fn narrow_profile_types_to_one_unit(
    types: &[String],
    activity: &[(String, Option<String>, u64)],
) -> Vec<String> {
    let wanted: HashSet<&str> = types.iter().map(String::as_str).collect();
    let mut by_unit: HashMap<ProfileValueUnit, (Vec<String>, u64)> = HashMap::new();
    for (raw_type, unit, sample_count) in activity {
        let trimmed = raw_type.trim();
        if !wanted.contains(trimmed) || *sample_count == 0 {
            continue;
        }
        let u = profile_value_unit(trimmed, unit.as_deref());
        let entry = by_unit.entry(u).or_insert_with(|| (Vec::new(), 0));
        if !entry.0.iter().any(|t| t == trimmed) {
            entry.0.push(trimmed.to_string());
        }
        entry.1 = entry.1.saturating_add(*sample_count);
    }

    let mut best: Option<(ProfileValueUnit, Vec<String>, u64)> = None;
    for (unit, (mut group_types, samples)) in by_unit {
        let better = match &best {
            None => true,
            Some((best_unit, _, best_samples)) => {
                samples > *best_samples
                    || (samples == *best_samples
                        && unit_preference(unit) < unit_preference(*best_unit))
            }
        };
        if better {
            group_types.sort();
            best = Some((unit, group_types, samples));
        }
    }

    match best {
        Some((_, narrowed, _)) => narrowed,
        None => types.to_vec(),
    }
}

fn extract_profile_attribute_filters(body: &Map<String, Value>) -> Vec<(String, String)> {
    let Some(obj) = body.get("attributes").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut filters = Vec::new();
    for (k, v) in obj {
        let key = k.trim();
        if key.is_empty() || validate_attribute_key(key).is_err() {
            continue;
        }
        let val = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        filters.push((key.to_string(), val));
    }
    filters
}

#[allow(clippy::too_many_arguments)]
fn append_profile_monitor_where(
    stmt: &mut Statement,
    project_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    entity_keys: &[String],
    attr_filters: &[(String, String)],
    singular_profile_type: Option<&str>,
    profile_types: &[String],
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(stmt, "primaryEntityId");
    if !entity_keys.is_empty() {
        stmt.push_sql(" AND hasAny(entityKeys, ");
        stmt.push_text_array_param(entity_keys, ParamOptions::plain());
        stmt.push_sql(")");
    }
    for (k, v) in attr_filters {
        stmt.push_sql(" AND ");
        stmt.append(&rows_with_attribute(k));
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(k, ParamOptions::plain());
        stmt.push_sql("] = ");
        stmt.push_text_param(v, ParamOptions::plain());
    }
    if let Some(search_pt) = singular_profile_type {
        stmt.push_sql(" AND positionCaseInsensitiveUTF8(profileType, ");
        stmt.push_text_param(search_pt, ParamOptions::plain());
        stmt.push_sql(") > 0");
    } else if !profile_types.is_empty() {
        stmt.push_sql(" AND profileType IN ");
        stmt.push_text_array_param(profile_types, ParamOptions::plain());
    }
}

/// `POST /telemetry/profiles/monitor-preview`
pub async fn profiles_monitor_preview(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) =
        authorize_guarded_read(&h, Some(&raw_body), "ProfileItemV3", "Invalid Project ID").await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let window_secs = body
        .get("lastXSecondsOfProfiles")
        .and_then(Value::as_i64)
        .unwrap_or(300)
        .clamp(60, 86_400);
    let end = Utc::now();
    let start = end - ChronoDuration::seconds(window_secs);
    let requested = extract_opt_string_vec(&body, "telemetryServiceIds")
        .or_else(|| extract_opt_string_vec(&body, "serviceIds"));
    let service_filter = scope.to_service_filter(requested.as_deref(), None);
    let entity_keys = extract_opt_string_vec(&body, "entityKeys").unwrap_or_default();
    let attr_filters = extract_profile_attribute_filters(&body);
    let singular_profile_type = opt_non_empty_str(&body, "profileType");
    let profile_types = extract_opt_string_vec(&body, "profileTypes").unwrap_or_default();
    let function_name =
        opt_non_empty_str(&body, "functionName").map(|s| s.chars().take(500).collect::<String>());

    let mut stmt = Statement::from_sql("SELECT count() AS profileCount FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileItemV3");
    append_profile_monitor_where(
        &mut stmt,
        &project_id,
        start,
        end,
        &service_filter,
        &entity_keys,
        &attr_filters,
        singular_profile_type.as_deref(),
        &profile_types,
    );

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let profile_count = rows
        .first()
        .map(|r| json_to_u64(r.get("profileCount")))
        .unwrap_or(0);

    let function_share = if let Some(ref fn_name) = function_name {
        // Narrow multi-type selections to one unit (`ProfileMonitorShare.ts:95-102`).
        let share_profile_types = if !profile_types.is_empty() && singular_profile_type.is_none() {
            let mut act_stmt = Statement::from_sql(
                "SELECT profileType, any(unit) AS unit, sum(sampleCount) AS sampleCount FROM ",
            );
            act_stmt.push_identifier(st.client.database());
            act_stmt.push_sql(".ProfileItemV3 WHERE projectId = ");
            act_stmt.push_param(ChParamType::String, project_id.clone());
            act_stmt.push_sql(" AND startTime >= ");
            act_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
            act_stmt.push_sql(" AND startTime <= ");
            act_stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
            act_stmt.push_sql(" AND retentionDate >= now()");
            service_filter.append_to_statement(&mut act_stmt, "primaryEntityId");
            act_stmt.push_sql(" GROUP BY profileType");
            let act_rows = st
                .client
                .query_statement_json_values(&act_stmt, &QuerySettings::interactive())
                .await?;
            let activity: Vec<(String, Option<String>, u64)> = act_rows
                .iter()
                .filter_map(Value::as_object)
                .map(|o| {
                    let pt = o
                        .get("profileType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let u = o
                        .get("unit")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let sc = json_to_u64(o.get("sampleCount"));
                    (pt, u, sc)
                })
                .collect();
            narrow_profile_types_to_one_unit(&profile_types, &activity)
        } else {
            profile_types.clone()
        };

        // Build Node's exact `buildStackShareQuery` (`ProfileAggregationService.ts:2419-2439,2665-2725`):
        // - counts each matching stack ONCE (`sumIf(value, arrayExists(...))`)
        // - matches case-insensitively on full frame string (function name OR file path)
        // - hydrates frameless samples via `ProfileStackV1` (`appendFramesMatch`)
        // - scopes samples to the exact same `ProfileItemV3` query (`entityKeys`, `attributes`, narrowed types)
        let slack_start = start - ChronoDuration::minutes(10);
        let slack_end = end + ChronoDuration::minutes(10);
        let mut around = Statement::from_sql(" WHERE projectId = ");
        around.push_param(ChParamType::String, project_id.clone());
        around.push_sql(" AND time >= ");
        around.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(slack_start),
        );
        around.push_sql(" AND time <= ");
        around.push_param(ChParamType::DateTime, format_clickhouse_datetime(slack_end));
        around.push_sql(" AND retentionDate >= now()");

        let mut frames_filter =
            Statement::from_sql("arrayExists(x -> positionCaseInsensitiveUTF8(x, ");
        frames_filter.push_text_param(fn_name, ParamOptions::plain());
        frames_filter.push_sql(") > 0, stacktrace)");

        let mut share_stmt = Statement::from_sql("SELECT toFloat64(sumIf(value, (");
        share_stmt.append(&frames_filter);
        share_stmt.push_sql(
            " OR (empty(stacktrace) AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ",
        );
        share_stmt.push_identifier(st.client.database());
        share_stmt.push_sql(".ProfileStackV1 WHERE projectId = ");
        share_stmt.push_param(ChParamType::String, project_id.clone());
        share_stmt.push_sql(" AND stacktraceHash GLOBAL IN (SELECT stacktraceHash FROM ");
        share_stmt.push_identifier(st.client.database());
        share_stmt.push_sql(".ProfileSampleItemV3");
        share_stmt.append(&around);
        share_stmt.push_sql(" AND empty(stacktrace) GROUP BY stacktraceHash) AND ");
        share_stmt.append(&frames_filter);
        share_stmt.push_sql(
            " GROUP BY stacktraceHash))))) AS matchedValue, \
            toFloat64(sum(value)) AS windowTotal, \
            count() AS windowSampleCount FROM ",
        );
        share_stmt.push_identifier(st.client.database());
        share_stmt.push_sql(".ProfileSampleItemV3");
        share_stmt.append(&around);
        share_stmt.push_sql(" AND profileId GLOBAL IN (SELECT profileId FROM ");
        share_stmt.push_identifier(st.client.database());
        share_stmt.push_sql(".ProfileItemV3");
        append_profile_monitor_where(
            &mut share_stmt,
            &project_id,
            start,
            end,
            &service_filter,
            &entity_keys,
            &attr_filters,
            singular_profile_type.as_deref(),
            &share_profile_types,
        );
        share_stmt.push_sql(")");

        let share_rows = st
            .client
            .query_statement_json_values(&share_stmt, &QuerySettings::interactive())
            .await?;
        let row = share_rows.first().and_then(Value::as_object);
        let read_f64 = |key: &str| -> f64 {
            row.and_then(|o| o.get(key))
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0)
        };
        let matched_val = read_f64("matchedValue");
        let window_total = read_f64("windowTotal");
        let window_sample_count = row
            .map(|o| json_to_u64(o.get("windowSampleCount")))
            .unwrap_or(0);
        let share_percent = if window_total > 0.0 {
            (((matched_val / window_total) * 10_000.0).round() / 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        json!({
            "functionName": fn_name,
            "sharePercent": share_percent,
            "windowSampleCount": window_sample_count,
        })
    } else {
        Value::Null
    };

    Ok((
        StatusCode::OK,
        Json(json!({
            "profileCount": profile_count,
            "functionShare": function_share,
            "startTime": start.to_rfc3339_opts(SecondsFormat::Millis, true),
            "endTime": end.to_rfc3339_opts(SecondsFormat::Millis, true),
        })),
    )
        .into_response())
}

/// `POST /telemetry/profiles/trace-presence`
pub async fn profiles_trace_presence(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, scope) = authorize_guarded_read(
        &h,
        Some(&raw_body),
        "ProfileSampleItemV3",
        "Invalid Project ID",
    )
    .await?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let service_filter = scope.to_service_filter(None, None);
    let span_ids = extract_opt_string_vec(&body, "spanIds").unwrap_or_default();
    let start = opt_datetime(&body, "startTime");
    let end = opt_datetime(&body, "endTime");

    // Node's primary contract takes singular `traceId` -> `{ sampleCount: number }`.
    let trace_id = opt_non_empty_str(&body, "traceId");
    let trace_ids = extract_opt_string_vec(&body, "traceIds").unwrap_or_default();

    let Some(tid) = trace_id else {
        if trace_ids.is_empty() {
            return Ok((
                StatusCode::OK,
                Json(json!({ "sampleCount": 0, "traceIds": [] })),
            )
                .into_response());
        }
        let mut stmt = Statement::from_sql("SELECT traceId, count() AS sampleCount FROM ");
        stmt.push_identifier(st.client.database());
        stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id);
        stmt.push_sql(" AND traceId IN ");
        stmt.push_text_array_param(&trace_ids, ParamOptions::plain());
        stmt.push_sql(" AND retentionDate >= now()");
        service_filter.append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(" GROUP BY traceId");
        let rows = st
            .client
            .query_statement_json_values(&stmt, &QuerySettings::interactive())
            .await?;
        let mut total_samples: u64 = 0;
        let mut found = Vec::new();
        for r in &rows {
            if let Some(t) = r.get("traceId").and_then(Value::as_str) {
                found.push(t.to_string());
            }
            total_samples = total_samples.saturating_add(json_to_u64(r.get("sampleCount")));
        }
        return Ok((
            StatusCode::OK,
            Json(json!({ "sampleCount": total_samples, "traceIds": found })),
        )
            .into_response());
    };

    let mut stmt = Statement::from_sql("SELECT count() AS sampleCount FROM ");
    stmt.push_identifier(st.client.database());
    stmt.push_sql(".ProfileSampleItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id);
    stmt.push_sql(" AND traceId = ");
    stmt.push_text_param(&tid, ParamOptions::plain());
    if !span_ids.is_empty() {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&span_ids, ParamOptions::plain());
    }
    if let Some(s) = start {
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(s));
    }
    if let Some(e) = end {
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(e));
    }
    stmt.push_sql(" AND retentionDate >= now()");
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let sample_count = rows
        .first()
        .map(|r| json_to_u64(r.get("sampleCount")))
        .unwrap_or(0);

    Ok((StatusCode::OK, Json(json!({ "sampleCount": sample_count }))).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_node_builder_and_profile_param_helpers_cover_all_branches() {
        let mut root = DiffNodeBuilder {
            function_name: "(root)".into(),
            ..DiffNodeBuilder::default()
        };
        // Empty frames on both baseline and comparison
        root.insert_stack(&[], 10, false);
        root.insert_stack(&[], 25, true);
        // Nested frames on baseline and comparison, plus comparison-only & zero-only node
        let stack_a = vec![
            ("main".into(), "main.rs".into(), 10, "app".into()),
            ("work".into(), "work.rs".into(), 20, "app".into()),
        ];
        let stack_b = vec![("new_fn".into(), "new.rs".into(), 5, "app".into())];
        root.insert_stack(&stack_a, 100, false);
        root.insert_stack(&stack_a, 150, true);
        root.insert_stack(&stack_b, 40, true);
        let j = root.to_json();
        assert_eq!(j["baselineValue"], 110);
        assert_eq!(j["comparisonValue"], 215);
        assert_eq!(j["children"].as_array().map(Vec::len), Some(2));

        let empty_node = DiffNodeBuilder::default();
        assert_eq!(empty_node.to_json()["deltaPercent"], 0.0);

        let body: Map<String, Value> = json!({
            "profileTypes": ["cpu"],
            "profileType": "heap",
            "search": "  foo  ",
            "blank": "   "
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(extract_profile_types(&body), vec!["cpu", "heap"]);
        assert_eq!(opt_non_empty_str(&body, "search").as_deref(), Some("foo"));
        assert!(opt_non_empty_str(&body, "blank").is_none());
    }
}
