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
//! What a window's samples hold is read by [`ou_telemetry::profile_stacks`] and counted into
//! functions by [`ou_telemetry::profile_functions`], for these routes as for OneUptime AI's
//! tools.

use crate::caller::RequestCaller;
use crate::profile_trees::{answer_with_trees, CallTree, Root, Time, TimeInBoth};
use crate::scope::{TelemetryReadScope, TelemetryServiceFilter};
use crate::telemetry_api::{
    authorize_guarded_read, extract_opt_string_vec, json_to_i64, json_to_u64,
    validate_attribute_key,
};
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::{StreamExt, TryStreamExt};
use ou_db_ch::{
    attribute_value, format_clickhouse_datetime, not_by_index, parse_datetime_value,
    rows_with_attribute, split_attribute_filters, ChParamType, ClickHouseClient, ParamOptions,
    QuerySettings, Statement,
};
use ou_telemetry::profile_frames::ProfileFrame;
use ou_telemetry::profile_functions::{
    are_comparable, compare_functions, first_changes, ComparedPart, FunctionChange, FunctionPart,
    FunctionSort, ProfileFunctions,
};
use ou_telemetry::profile_kinds::{OneUnit, TypeInWindow};
use ou_telemetry::profile_stacks::{NamedFunction, ProfileWindow, WindowTotals};
use ou_wire::copy_safe_json_value;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Maximum services compared in `/telemetry/profiles/service-hot-spots`.
const MAX_HOT_SPOT_SERVICES: usize = 6;
/// How many of them are read at once.
const HOT_SPOTS_AT_ONCE: usize = 3;
/// How many functions are named of each, by what they took themselves, before those of the
/// application's own code.
const HOT_SPOT_FUNCTIONS: usize = 10;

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

/// The time a request names under `key`. One that cannot be read is refused: an answer about
/// another time than was meant looks like any other.
fn opt_datetime(
    body: &Map<String, Value>,
    key: &str,
) -> Result<Option<DateTime<Utc>>, AnalyticsApiError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(time) => parse_datetime_value(time)
            .map(Some)
            .map_err(|_| AnalyticsApiError::BadData(format!("{key} is not a valid date"))),
    }
}

/// The times a request names under `keys`: where one is left out, it is refused with `required`.
fn required_times<const N: usize>(
    body: &Map<String, Value>,
    keys: [&str; N],
    required: &str,
) -> Result<[DateTime<Utc>; N], AnalyticsApiError> {
    let mut times = [DateTime::<Utc>::UNIX_EPOCH; N];
    for (time, key) in times.iter_mut().zip(keys) {
        *time = opt_datetime(body, key)?
            .ok_or_else(|| AnalyticsApiError::BadData(required.to_owned()))?;
    }
    Ok(times)
}

/// Refuses a request that names no profile, no trace and no time to read the samples of.
fn assert_samples_are_named(body: &Map<String, Value>) -> Result<(), AnalyticsApiError> {
    let is_of = |column: &str| opt_non_empty_str(body, column).is_some();
    if is_of("profileId") || is_of("traceId") || opt_datetime(body, "startTime")?.is_some() {
        return Ok(());
    }
    Err(AnalyticsApiError::BadData(
        "Either profileId, startTime, or traceId must be provided".to_owned(),
    ))
}

/// A window's start and end, where they are given.
type OptTimeWindow = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// The services a request asks for, of those its caller may read.
fn asked_services(scope: &TelemetryReadScope, body: &Map<String, Value>) -> TelemetryServiceFilter {
    let requested = extract_opt_string_vec(body, "serviceIds");
    let excluded = extract_opt_string_vec(body, "excludedServiceIds");
    scope.to_service_filter(requested.as_deref(), excluded.as_deref())
}

/// The samples of `services` taken between two times, of the types of profiles a request names.
fn window_of<'a>(
    st: &'a AnalyticsApiState,
    project_id: &'a str,
    services: &TelemetryServiceFilter,
    body: &Map<String, Value>,
    (start, end): OptTimeWindow,
) -> ProfileWindow<'a> {
    let mut window = ProfileWindow::new(&st.client, project_id);
    window.taken_between(start, end);
    services.append_to_statement(&mut window.samples, "primaryEntityId");
    window.of_types(&extract_profile_types(body));
    window
}

/// How long before a profile's start and after its end its samples may be stamped: a profiler gives
/// each the time it was taken at, by a clock of its own.
const SAMPLE_TIME_SLACK_MINUTES: i64 = 10;

/// When the samples of the profile `id` were taken: from the first to the last time its rows name,
/// since a profile may be sent twice, one id be given to several, and an end be before its start.
///
/// Samples are kept by the day, so by their profile alone every day that is kept is opened. A
/// profile without a row of its own has no time, and its samples are looked for in all of them.
pub(crate) async fn time_of_profile(
    client: &ClickHouseClient,
    project_id: &str,
    services: &TelemetryServiceFilter,
    id: &str,
) -> Result<OptTimeWindow, AnalyticsApiError> {
    let mut statement = Statement::from_sql(
        "SELECT count() AS profiles, toUnixTimestamp64Milli(min(least(startTime, endTime))) AS first, \
         toUnixTimestamp64Milli(max(greatest(startTime, endTime))) AS last FROM ",
    );
    statement.push_identifier(client.database());
    statement.push_sql(".ProfileItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id);
    services.append_to_statement(&mut statement, "primaryEntityId");
    statement.push_sql(" AND profileId = ");
    statement.push_text_param(id, ParamOptions::plain());
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::interactive())
        .await?;
    let number = |key| json_to_i64(rows.first()?.get(key));
    if number("profiles").unwrap_or(0) == 0 {
        return Ok((None, None));
    }
    let slack = ChronoDuration::minutes(SAMPLE_TIME_SLACK_MINUTES);
    let at = |key| number(key).and_then(DateTime::from_timestamp_millis);
    Ok((
        at("first").and_then(|first| first.checked_sub_signed(slack)),
        at("last").and_then(|last| last.checked_add_signed(slack)),
    ))
}

/// The samples a request about one window reads: those of the profile, the trace or the spans it
/// names, in the time it names, or in the last hour when it names no profile and no trace.
async fn asked_window<'a>(
    st: &'a AnalyticsApiState,
    project_id: &'a str,
    scope: &TelemetryReadScope,
    body: &Map<String, Value>,
) -> Result<ProfileWindow<'a>, AnalyticsApiError> {
    let [profile, trace] = ["profileId", "traceId"].map(|key| opt_non_empty_str(body, key));
    let (mut start, mut end) = (
        opt_datetime(body, "startTime")?,
        opt_datetime(body, "endTime")?,
    );
    if profile.is_none() && trace.is_none() {
        let last = end.unwrap_or_else(Utc::now);
        start = start.or(Some(last - ChronoDuration::hours(1)));
        end = Some(last);
    }
    let services = asked_services(scope, body);
    let mut window = window_of(st, project_id, &services, body, (start, end));
    if let Some(profile) = profile {
        let (first, last) = time_of_profile(&st.client, project_id, &services, &profile).await?;
        window.taken_between(first, last);
        window.samples.push_sql(" AND profileId = ");
        window
            .samples
            .push_text_param(&profile, ParamOptions::plain());
    }
    if let Some(trace) = trace {
        window.samples.push_sql(" AND traceId = ");
        window
            .samples
            .push_text_param(&trace, ParamOptions::plain());
    }
    let span_ids = extract_opt_string_vec(body, "spanIds").unwrap_or_default();
    if !span_ids.is_empty() {
        window.samples.push_sql(" AND spanId IN ");
        window
            .samples
            .push_text_array_param(&span_ids, ParamOptions::plain());
    }
    Ok(window)
}

/// A window's functions and what all its samples hold.
fn functions_json(functions: &[FunctionPart], window: WindowTotals) -> Map<String, Value> {
    let functions: Vec<Value> = functions
        .iter()
        .map(|part| {
            json!({
                "functionName": part.function,
                "fileName": part.file,
                "lineNumber": part.line,
                "selfValue": part.self_value,
                "totalValue": part.total_value,
                "sampleCount": part.sample_count,
                "frameType": part.frame_type,
                "ownValue": part.own_value,
            })
        })
        .collect();
    let mut answer = window_json(window);
    answer.insert("functions".to_owned(), json!(functions));
    answer
}

/// What all the samples of a window hold.
fn window_json(window: WindowTotals) -> Map<String, Value> {
    Map::from_iter([
        ("windowTotal".to_owned(), json!(window.value)),
        ("windowSampleCount".to_owned(), json!(window.samples)),
        ("truncated".to_owned(), json!(window.truncated)),
    ])
}

/// An answer that is JSON already.
fn json_text(text: String) -> Response {
    let content_type = (header::CONTENT_TYPE, "application/json");
    (StatusCode::OK, [content_type], text).into_response()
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

    assert_samples_are_named(&body)?;
    let mut tree = CallTree::<Time>::new();
    let window = asked_window(&st, &project_id, &scope, &body)
        .await?
        .read(|stack| {
            tree.add_stack(stack.frames().rev(), |time, ends_here| {
                time.add(stack.value, ends_here);
            });
        })
        .await?;
    tree.count_at_root(|time| time.set_total(window.value));

    Ok(json_text(answer_with_trees(
        Map::from_iter([("truncated".to_owned(), json!(window.truncated))]),
        &[("flamegraph", &tree.to_json(Root::ALL))],
    )))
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
/// scope in `project_id`, with at most `max_limit` functions by what it is sorted by.
pub(crate) async fn function_list_of(
    st: &AnalyticsApiState,
    project_id: &str,
    scope: &TelemetryReadScope,
    raw_body: &Value,
    max_limit: u64,
) -> Result<Value, AnalyticsApiError> {
    let safe = copy_safe_json_value(raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let sort = FunctionSort::named(body.get("sortBy").and_then(Value::as_str));
    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, max_limit.max(1)) as usize;

    let window = asked_window(st, project_id, scope, &body).await?;
    let (functions, window) = ProfileFunctions::read(&window).await?;
    let functions = functions.first(limit, sort);
    Ok(Value::Object(functions_json(&functions, window)))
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
        if unique_services.contains(&s) {
            continue;
        }
        if unique_services.len() == MAX_HOT_SPOT_SERVICES {
            return Err(AnalyticsApiError::BadData(format!(
                "serviceIds cannot exceed {MAX_HOT_SPOT_SERVICES} services"
            )));
        }
        unique_services.push(s);
    }

    let now = Utc::now();
    let end = opt_datetime(&body, "endTime")?.unwrap_or(now);
    let start = opt_datetime(&body, "startTime")?.unwrap_or_else(|| end - ChronoDuration::hours(1));
    let reads: Vec<_> = unique_services
        .iter()
        .map(|service_id| {
            let services = scope.to_service_filter(Some(std::slice::from_ref(service_id)), None);
            hot_spots_of(&st, &project_id, service_id, services, &body, (start, end))
        })
        .collect();
    let services: Vec<Value> = futures::stream::iter(reads)
        .buffered(HOT_SPOTS_AT_ONCE)
        .try_collect()
        .await?;

    Ok((StatusCode::OK, Json(json!({ "services": services }))).into_response())
}

/// The functions that took the most of the window of one service, `services` being that one when
/// the caller may read it.
async fn hot_spots_of(
    st: &AnalyticsApiState,
    project_id: &str,
    service_id: &str,
    services: TelemetryServiceFilter,
    body: &Map<String, Value>,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Value, AnalyticsApiError> {
    let (functions, window) = if services.denies_all() {
        Default::default()
    } else {
        let window = window_of(st, project_id, &services, body, (Some(start), Some(end)));
        ProfileFunctions::read(&window).await?
    };
    let functions = functions.first(HOT_SPOT_FUNCTIONS, FunctionSort::SelfValue);
    let mut answer = functions_json(&functions, window);
    answer.insert("serviceId".to_owned(), json!(service_id));
    Ok(Value::Object(answer))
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
    let end = opt_datetime(&body, "endTime")?.unwrap_or(now);
    let start = opt_datetime(&body, "startTime")?.unwrap_or_else(|| end - ChronoDuration::hours(1));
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
        .query_statement_json_values(&stmt, &ProfileWindow::settings())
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

    let [baseline_start, baseline_end, comparison_start, comparison_end] = required_times(
        &body,
        [
            "baselineStartTime",
            "baselineEndTime",
            "comparisonStartTime",
            "comparisonEndTime",
        ],
        "baselineStartTime, baselineEndTime, comparisonStartTime, and comparisonEndTime are all required",
    )?;

    let services = asked_services(&scope, &body);
    let window =
        |start, end| window_of(&st, &project_id, &services, &body, (Some(start), Some(end)));

    // The later window first: a function that moved is shown at the line it is at now.
    let mut tree = CallTree::<TimeInBoth>::new();
    let comparison = window(comparison_start, comparison_end)
        .read(|stack| {
            tree.add_stack(stack.frames().rev(), |time, ends_here| {
                time.comparison.add(stack.value, ends_here);
            });
        })
        .await?;
    let baseline = window(baseline_start, baseline_end)
        .read(|stack| {
            tree.add_stack(stack.frames().rev(), |time, ends_here| {
                time.baseline.add(stack.value, ends_here);
            });
        })
        .await?;
    tree.count_at_root(|time| {
        time.baseline.set_total(baseline.value);
        time.comparison.set_total(comparison.value);
    });

    let truncated = baseline.truncated || comparison.truncated;
    Ok(json_text(answer_with_trees(
        Map::from_iter([("truncated".to_owned(), json!(truncated))]),
        &[("diffFlamegraph", &tree.to_json(Root::ALL))],
    )))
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
    let max_frames = raw_body
        .get("maxFrames")
        .and_then(Value::as_u64)
        .and_then(|frames| usize::try_from(frames).ok())
        .unwrap_or(usize::MAX);
    let focus = function_focus_of(&st, &project_id, &scope, &raw_body, max_frames).await?;
    Ok(json_text(focus))
}

/// What `POST /telemetry/profiles/function-focus` answers for a caller held to the profiles'
/// read scope in `project_id`, as JSON: the callers and the callees at most `max_frames` away
/// from the function, the time of those further away with the last of them.
pub(crate) async fn function_focus_of(
    st: &AnalyticsApiState,
    project_id: &str,
    scope: &TelemetryReadScope,
    raw_body: &Value,
    max_frames: usize,
) -> Result<String, AnalyticsApiError> {
    let safe = copy_safe_json_value(raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let text = |key: &str| body.get(key).and_then(Value::as_str);
    let function = NamedFunction {
        name: text("functionName").unwrap_or_default(),
        file: text("fileName"),
    };
    if function.name.is_empty() && function.file.is_none_or(str::is_empty) {
        return Err(AnalyticsApiError::BadData(
            "functionName is required".to_owned(),
        ));
    }
    assert_samples_are_named(&body)?;

    let mut callers = CallTree::<Time>::new();
    let mut callees = CallTree::<Time>::new();
    // Its file, its line and its type in the heaviest stack through it.
    let mut found: Option<(String, u32, String)> = None;
    let (window, totals) = asked_window(st, project_id, scope, &body)
        .await?
        .read_function(&function, |stack| {
            // The call nearest the root: what the function called from there, itself again
            // included, is below it, and each stack is counted once.
            let is_it = |(frame, _): (ProfileFrame<'_>, &str)| function.is_in(&frame);
            let Some(at) = stack.frames().rposition(is_it) else {
                return;
            };
            if let Some((frame, frame_type)) = stack.frames().nth(at) {
                let (_, line, _) = found.get_or_insert_with(|| {
                    (frame.file.to_owned(), frame.line, frame_type.to_owned())
                });
                if *line == 0 {
                    *line = frame.line;
                }
            }
            let count = |time: &mut Time, ends_here| time.add(stack.value, ends_here);
            callers.add_stack(stack.frames().skip(at + 1).take(max_frames), count);
            callees.add_stack(stack.frames().take(at).rev().take(max_frames), count);
        })
        .await?;

    let (file, line, frame_type) = found.unwrap_or_default();
    let root = Root {
        function: function.name,
        file: function.file.unwrap_or(&file),
        frame_type: &frame_type,
    };
    for tree in [&mut callers, &mut callees] {
        tree.count_at_root(|time| time.set_total(totals.total_value));
    }
    let mut fields = window_json(window);
    fields.extend([
        ("functionName".to_owned(), json!(root.function)),
        ("fileName".to_owned(), json!(root.file)),
        ("lineNumber".to_owned(), json!(line)),
        ("totalValue".to_owned(), json!(totals.total_value)),
        ("selfValue".to_owned(), json!(totals.self_value)),
        ("sampleCount".to_owned(), json!(totals.samples)),
    ]);
    Ok(answer_with_trees(
        fields,
        &[
            ("callers", &callers.to_json(root)),
            ("callees", &callees.to_json(root)),
        ],
    ))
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

    let required = "startTime, endTime, and breakdownBy are all required";
    let [start, end] = required_times(&body, ["startTime", "endTime"], required)?;
    let breakdown_by = body
        .get("breakdownBy")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData(required.to_owned()))?;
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
        stmt.push_sql("SELECT ");
        stmt.append(&attribute_value(breakdown_by));
        stmt.push_sql(" AS value, sum(sampleCount) AS sampleCount, count() AS profileCount FROM ");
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
        .query_statement_json_values(&stmt, &ProfileWindow::settings())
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

    let [before_start, before_end, after_start, after_end] = required_times(
        &body,
        [
            "beforeStartTime",
            "beforeEndTime",
            "afterStartTime",
            "afterEndTime",
        ],
        "beforeStartTime, beforeEndTime, afterStartTime and afterEndTime are all required",
    )?;

    let limit = body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;

    let services = asked_services(&scope, &body);
    let window =
        |start, end| window_of(&st, &project_id, &services, &body, (Some(start), Some(end)));
    let before = window(before_start, before_end);
    let after = window(after_start, after_end);
    let ((earlier, before), (later, after)) = tokio::try_join!(
        ProfileFunctions::read(&before),
        ProfileFunctions::read(&after)
    )?;
    let changes = compare_functions((&earlier, &before), (&later, &after));
    let changes: Vec<Value> = first_changes(changes, limit)
        .iter()
        .map(change_json)
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "changes": changes,
            "before": window_json(before),
            "after": window_json(after),
            "isFooted": are_comparable(&before, &after),
        })),
    )
        .into_response())
}

/// What changed of one function between two windows: its part of a window it is not in is null.
fn change_json(change: &FunctionChange) -> Value {
    let points = |share: f64| (share * 100.0).round() / 100.0;
    let part_json = |part: Option<ComparedPart>| {
        part.map(|part| {
            json!({
                "selfValue": part.self_value,
                "totalValue": part.total_value,
                "sampleCount": part.sample_count,
                "ownValue": part.own_value,
                "selfShare": points(part.self_share),
                "totalShare": points(part.total_share),
                "ownShare": points(part.own_share),
            })
        })
    };
    json!({
        "functionName": change.function,
        "fileName": change.file,
        "lineNumber": change.line,
        "frameType": change.frame_type,
        "before": part_json(change.before),
        "after": part_json(change.after),
        "selfShareChange": points(change.self_share_change),
        "totalShareChange": points(change.total_share_change),
        "ownShareChange": points(change.own_share_change),
        "direction": change.direction.as_str(),
    })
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
    let end = opt_datetime(&body, "endTime")?.unwrap_or(now);
    let start = opt_datetime(&body, "startTime")?.unwrap_or_else(|| end - ChronoDuration::hours(1));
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
        .query_statement_json_values(&stmt, &ProfileWindow::settings())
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

/// The conditions of the filters on attributes that a Profile monitor is saved with, which its own
/// check holds a profile to: a bare value is "is", and any other operator is an object. Those that
/// compare a value, and those that search one.
fn profile_attribute_conditions(
    body: &Map<String, Value>,
) -> Result<(Statement, Statement), AnalyticsApiError> {
    let asked = body.get("attributes").and_then(Value::as_object);
    let filters: Map<String, Value> = asked
        .into_iter()
        .flatten()
        .filter(|(key, _)| !key.trim().is_empty())
        .map(|(key, filter)| (key.trim().to_string(), filter.clone()))
        .collect();
    Ok(split_attribute_filters(&filters, validate_attribute_key)?)
}

#[allow(clippy::too_many_arguments)]
fn append_profile_monitor_where(
    stmt: &mut Statement,
    project_id: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    service_filter: &TelemetryServiceFilter,
    entity_keys: &[String],
    (attribute_values, attribute_searches): &(Statement, Statement),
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
    stmt.append(attribute_values);
    if let Some(search_pt) = singular_profile_type {
        let mut searched = Statement::from_sql("positionCaseInsensitiveUTF8(profileType, ");
        searched.push_text_param(search_pt, ParamOptions::plain());
        searched.push_sql(") > 0");
        stmt.push_sql(" AND ");
        stmt.append(&not_by_index(&searched, None));
    } else if !profile_types.is_empty() {
        stmt.push_sql(" AND profileType IN ");
        stmt.push_text_array_param(profile_types, ParamOptions::plain());
    }
    stmt.append(attribute_searches);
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
    let attribute_conditions = profile_attribute_conditions(&body)?;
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
        &attribute_conditions,
        singular_profile_type.as_deref(),
        &profile_types,
    );

    // A count of profiles, not of their samples.
    let rows = st
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let profile_count = rows
        .first()
        .map(|r| json_to_u64(r.get("profileCount")))
        .unwrap_or(0);

    let function_share = if let Some(ref fn_name) = function_name {
        let mut types_stmt = Statement::from_sql("SELECT ");
        types_stmt.push_sql(TypeInWindow::COLUMNS);
        types_stmt.push_sql(" FROM ");
        types_stmt.push_identifier(st.client.database());
        types_stmt.push_sql(".ProfileItemV3");
        append_profile_monitor_where(
            &mut types_stmt,
            &project_id,
            start,
            end,
            &service_filter,
            &entity_keys,
            &attribute_conditions,
            singular_profile_type.as_deref(),
            &profile_types,
        );
        types_stmt.push_sql(" ");
        types_stmt.push_sql(TypeInWindow::GROUPING);
        let types: Vec<TypeInWindow> = st
            .client
            .query_statement_rows(&types_stmt, &QuerySettings::interactive())
            .await?;
        // As the monitor's own check reads it: of the types it reads, those with one unit.
        let read = OneUnit::of(&types);
        let (share_type_text, share_types) = match &read {
            Some(read) => (None, read.types.as_slice()),
            None => (singular_profile_type.as_deref(), profile_types.as_slice()),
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
            &attribute_conditions,
            share_type_text,
            share_types,
        );
        share_stmt.push_sql(")");

        let share_rows = st
            .client
            .query_statement_json_values(&share_stmt, &ProfileWindow::settings())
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
            "profileTypes": read.as_ref().map(|read| &read.types),
            "leftOutProfileTypes": read.as_ref().map(|read| &read.left_out),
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
    let start = opt_datetime(&body, "startTime")?;
    let end = opt_datetime(&body, "endTime")?;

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
        service_filter.append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(" AND traceId IN ");
        stmt.push_text_array_param(&trace_ids, ParamOptions::plain());
        stmt.push_sql(" AND retentionDate >= now() GROUP BY traceId");
        let rows = st
            .client
            .query_statement_json_values(&stmt, &ProfileWindow::settings())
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
    if let Some(s) = start {
        stmt.push_sql(" AND time >= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(s));
    }
    if let Some(e) = end {
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(e));
    }
    service_filter.append_to_statement(&mut stmt, "primaryEntityId");
    stmt.push_sql(" AND traceId = ");
    stmt.push_text_param(&tid, ParamOptions::plain());
    if !span_ids.is_empty() {
        stmt.push_sql(" AND spanId IN ");
        stmt.push_text_array_param(&span_ids, ParamOptions::plain());
    }
    stmt.push_sql(" AND retentionDate >= now()");

    let rows = st
        .client
        .query_statement_json_values(&stmt, &ProfileWindow::settings())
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
    fn profile_param_helpers_cover_all_branches() {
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
