//! What the Service Map shows beside its graph, read as Node reads it.
//!
//! - `POST /api/telemetry/service-dependency-timeseries`
//!   (`ServiceDependencyTimeseriesAPI`): the call history of one edge. It
//!   counts the calls from a caller service to a callee service, their
//!   errors and their mean latency, in time buckets over a range the
//!   Dashboard picks, straight from the spans in ClickHouse. It is the
//!   parent/child join of the service dependency job
//!   (`ComputeServiceDependencies`) kept to one pair: an entry span
//!   (server or consumer) of the callee whose parent is a span of the
//!   caller.
//! - `POST /api/telemetry/service-operational-status`
//!   (`ServiceOperationalStatusAPI`): each service's active incidents and
//!   alerts, those whose current state comes before the project's resolved
//!   state, with the worst severity of each.
//!
//! Every read is made with the caller's own permissions. The names the
//! Dashboard sends become the `Service` rows the caller may read, and only
//! those rows' ids reach ClickHouse, as bound parameters. Spans are read
//! only for services whose traces the caller may read.

use crate::caller_guard::{CallerGuard, Check, Holding, Model, TableRead};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{
    may_operate_on_table, CallerContext, OperationKind, TelemetryReadScope,
};
use ou_analytics_api::AnalyticsApiError;
use ou_base_api::router::route_error_answer;
use ou_db_ch::statement::{format_clickhouse_datetime64, ParamOptions};
use ou_db_ch::{
    ChParamType, ClickHouseError, QueryGuardrailTier, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, relation_id, DbError, HeldPermissions, InteractionProps, PgService};
use ou_model_hooks::state_order;
use ou_schema_ir::{find_ch_table, PgTableDescriptor};
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The most services, incidents and alerts one read takes (`LIMIT_PER_PROJECT`).
pub const LIMIT_PER_PROJECT: u32 = 10_000;
/// The most states of a project one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;
/// The most names one status request asks about (`MAX_SERVICE_NAMES`).
pub const MAX_SERVICE_NAMES: usize = 10_000;
/// The incidents, and the alerts, a service's status lists (`MAX_ITEMS_PER_SERVICE`).
pub const MAX_ITEMS_PER_SERVICE: usize = 5;

/// About this many buckets a series (`TARGET_BUCKETS`).
pub const TARGET_BUCKETS: i64 = 60;
/// The smallest bucket the series picks itself (`MIN_BUCKET_SECONDS`).
pub const MIN_BUCKET_SECONDS: i64 = 60;
/// The largest bucket the series picks itself (`MAX_BUCKET_SECONDS`).
pub const MAX_BUCKET_SECONDS: i64 = 24 * 60 * 60;
/// The largest bucket the Dashboard may ask for (`MAX_REQUESTED_BUCKET_SECONDS`).
pub const MAX_REQUESTED_BUCKET_SECONDS: i64 = 30 * 24 * 60 * 60;
/// The longest range a series covers (`MAX_RANGE_DAYS`).
pub const MAX_RANGE_DAYS: i64 = 93;
/// The most buckets a series holds (`MAX_RESULT_BUCKETS`).
pub const MAX_RESULT_BUCKETS: i64 = 500;
/// The most spans each side of the join reads (`MAX_SPANS_PER_SIDE`).
pub const MAX_SPANS_PER_SIDE: u64 = 500_000;
/// How long a series read may run (`maxExecutionTimeInSeconds`).
const QUERY_TIME_LIMIT_SECONDS: u32 = 30;
/// How much memory a series read may use (`maxMemoryUsageInBytes`).
const QUERY_MAX_MEMORY_BYTES: u64 = 2_000_000_000;

/// `CommonAPI`'s refusal of a request that names no project.
pub(crate) const PROJECT_NOT_FOUND: &str = "Project not found in request";
/// What the series refuses a caller who may not read traces with.
const TRACES_REFUSED: &str = "You do not have permission to read traces for this project.";
/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot read the project's services.";
/// What a server without its ClickHouse database answers.
const NO_CLICKHOUSE: &str =
    "This server is not connected to a ClickHouse database, so it cannot read the services' spans.";

/// Who may ask for an edge's call history: someone signed in, or holding a
/// key, who names a project and may read its traces.
static TIMESERIES_CALLER: CallerGuard = CallerGuard::thrown(&[
    Check::Credentials,
    Check::ProjectInRequest,
    Check::Holds(
        Holding::ModelRead(Model::Analytics("SpanItemV3")),
        TRACES_REFUSED,
    ),
]);

/// The read of the project's services that both routes make. `Service`
/// declares some of its readers twice, and Node's refusal names them as
/// declared.
pub static SERVICE_NAMES_READ: TableRead = TableRead {
    table: "Service",
    columns: &["_id", "name"],
    singular_name: "Service",
    records: "services",
    permissions: &[
        ("ProjectOwner", "Project Owner"),
        ("ProjectAdmin", "Project Admin"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ProjectMember", "Project Member"),
        ("Viewer", "Viewer"),
        ("SettingsAdmin", "Settings Admin"),
        ("SettingsMember", "Settings Member"),
        ("SettingsViewer", "Settings Viewer"),
        ("ReadService", "Read Service"),
        ("ServiceAdmin", "Service Admin"),
        ("ServiceMember", "Service Member"),
        ("ServiceViewer", "Service Viewer"),
    ],
};

/// The status route asks only for a project before it reads the body.
static STATUS_CALLER: CallerGuard = CallerGuard::thrown(&[Check::ProjectInRequest]);

/// The read of the project's services, refused in Node's words.
static SERVICES_READ: CallerGuard = CallerGuard::thrown(&[Check::Reads(&SERVICE_NAMES_READ)]);

// ============================================================================
// Shared answers
// ============================================================================

/// What a route throws to Node's error handler: `{ error }`.
pub(crate) fn thrown(code: ExceptionCode, message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code,
        message: message.into(),
    }
    .into_response()
}

/// The request's body as Express's JSON parser hands it on: `{}` when there
/// is none.
pub(crate) fn read_body(body: &Bytes) -> Result<Value, Response> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_slice(body)
        .map_err(|_| thrown(ExceptionCode::BadDataException, "Invalid JSON body."))
}

/// The request's `x-request-id`, which an unexplained failure's reference
/// is taken from.
pub(crate) fn request_id_of(headers: &RequestHeaders) -> Option<&str> {
    headers
        .get(ou_wire::HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
}

/// `wire` as a response, with its `Retry-After` when it has one.
pub(crate) fn wire_answer(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(Value::Object(wire.body))).into_response();
    if let Some(seconds) = wire
        .retry_after
        .and_then(|seconds| HeaderValue::from_str(&seconds).ok())
    {
        response.headers_mut().insert(header::RETRY_AFTER, seconds);
    }
    response
}

/// A read that failed, as Node's error handler answers it: a refusal in its
/// words, and a failure of the database as one it cannot explain.
fn db_failure(err: &DbError, headers: &RequestHeaders) -> Response {
    wire_answer(route_error_answer(err, request_id_of(headers)))
}

/// A failure of this server's own setup, said as it is.
pub(crate) fn server_failure(message: &str, headers: &RequestHeaders) -> Response {
    wire_answer(build_error_response(
        ExceptionCode::ServerException,
        message,
        ErrorField::Error,
        None,
        request_id_of(headers),
        None,
    ))
}

/// A ClickHouse read that failed (`ClickhouseReadResult.toReadError`): a
/// read stopped at its time limit says so; anything else is a failure the
/// server cannot explain, kept in its log.
fn clickhouse_failure(err: &ClickHouseError, headers: &RequestHeaders) -> Response {
    let request_id = request_id_of(headers);
    if err.is_timeout() {
        return wire_answer(build_error_response(
            ExceptionCode::QueryTimeoutException,
            &format!(
                "This query took longer than {QUERY_TIME_LIMIT_SECONDS} seconds and was stopped before it finished. Try a shorter time range or more specific filters."
            ),
            ErrorField::Error,
            None,
            request_id,
            None,
        ));
    }
    tracing::error!(
        request_id = request_id.unwrap_or(""),
        error = %err,
        "a service dependency series could not be read"
    );
    wire_answer(build_error_response(
        ExceptionCode::ServerException,
        "",
        ErrorField::Error,
        None,
        request_id,
        None,
    ))
}

pub(crate) fn ok(body: Value) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

/// `value`'s fields, or none.
fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table: {name}")))
}

/// The rows of the project `project_id`.
fn in_project(project_id: &str) -> Map<String, Value> {
    object(json!({ "projectId": project_id }))
}

// ============================================================================
// JavaScript's readings of a request
// ============================================================================

/// What JavaScript's `Number()` reads `text` as: 0 for white space alone, a
/// hexadecimal, octal or binary integer after its prefix, a decimal, or
/// `Infinity`; NaN for anything else.
fn js_number_text(text: &str) -> f64 {
    let trimmed = ou_config::js::trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            if digits.is_empty() {
                return f64::NAN;
            }
            return digits
                .chars()
                .try_fold(0.0_f64, |value, c| {
                    c.to_digit(radix)
                        .map(|digit| value * f64::from(radix) + f64::from(digit))
                })
                .unwrap_or(f64::NAN);
        }
    }
    let unsigned = trimmed.trim_start_matches(['+', '-']);
    if unsigned == "Infinity" {
        // A sign is allowed once.
        if trimmed.len() - unsigned.len() > 1 {
            return f64::NAN;
        }
        return if trimmed.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // Rust reads `inf` and `nan` as numbers; JavaScript reads only digits.
    if !unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// What JavaScript's `Number()` reads a body value as: NaN for none.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_number_text(text),
        // An array reads as its one element's text does ("" for none).
        Some(Value::Array(items)) => match items.as_slice() {
            [] => 0.0,
            [Value::Bool(_)] => f64::NAN,
            [only] => js_number(Some(only)),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `number` as JavaScript writes it into JSON: a whole number without a
/// fraction, NaN and the infinities as `null`.
fn js_number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        Value::from(number as i64)
    } else {
        Value::from(number)
    }
}

/// The moment `text` names, as Node's readers of a date take one
/// (`OneUptimeDate.fromString`, `new Date`): trimmed, in RFC 3339 or ISO
/// 8601 with its offset, without one in UTC (the server's clock), a day
/// alone at its midnight, or in RFC 2822. Kept to the millisecond, as a
/// JavaScript `Date` keeps it. `None` for anything else.
pub(crate) fn read_moment(text: &str) -> Option<DateTime<Utc>> {
    let text = ou_config::js::trim(text);
    let with_offset = |at: DateTime<chrono::FixedOffset>| at.with_timezone(&Utc);
    let at = DateTime::parse_from_rfc3339(text)
        .map(with_offset)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M%:z").map(with_offset))
        .ok()
        .or_else(|| {
            let local = text.strip_suffix('Z').unwrap_or(text);
            [
                "%Y-%m-%dT%H:%M:%S%.f",
                "%Y-%m-%d %H:%M:%S%.f",
                "%Y-%m-%dT%H:%M",
                "%Y-%m-%d %H:%M",
            ]
            .iter()
            .find_map(|format| NaiveDateTime::parse_from_str(local, format).ok())
            .or_else(|| {
                NaiveDate::parse_from_str(local, "%Y-%m-%d")
                    .ok()
                    .and_then(|day| day.and_hms_opt(0, 0, 0))
            })
            .map(|at| at.and_utc())
        })
        .or_else(|| DateTime::parse_from_rfc2822(text).ok().map(with_offset))?;
    DateTime::from_timestamp_millis(at.timestamp_millis())
}

// ============================================================================
// POST /telemetry/service-dependency-timeseries
// ============================================================================

/// An edge's call history, as the Dashboard asks for it.
#[derive(Debug, Clone, PartialEq)]
pub struct TimeseriesRequest {
    /// The service the calls come from, as the map names it.
    pub caller_service_name: String,
    /// The service the calls go to, as the map names it.
    pub callee_service_name: String,
    /// Where the range starts.
    pub start_time: DateTime<Utc>,
    /// Where the range ends.
    pub end_time: DateTime<Utc>,
    /// The range in whole seconds, rounded up.
    pub range_seconds: i64,
    /// The bucket the Dashboard asks for, as `Number()` reads it (NaN for none).
    pub requested_bucket_seconds: f64,
}

/// `parseDate`: a text that is not empty, read as `OneUptimeDate.fromString`
/// reads it.
fn parse_date(value: Option<&Value>, field: &str) -> Result<DateTime<Utc>, String> {
    let Some(text) = value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    else {
        return Err(format!("{field} is required"));
    };
    read_moment(text).ok_or_else(|| format!("{field} is not a valid date"))
}

/// Reads the series request in `body`, refusing what Node refuses in its words.
pub fn parse_timeseries_request(body: &Value) -> Result<TimeseriesRequest, String> {
    let name = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
    };
    let (Some(caller), Some(callee)) = (name("callerServiceName"), name("calleeServiceName"))
    else {
        return Err("callerServiceName and calleeServiceName are required".to_string());
    };
    let start_time = parse_date(body.get("startTime"), "startTime")?;
    let end_time = parse_date(body.get("endTime"), "endTime")?;
    if end_time <= start_time {
        return Err("endTime must be after startTime".to_string());
    }
    let range_ms = (end_time - start_time).num_milliseconds();
    let range_seconds = (range_ms + 999) / 1000;
    if range_seconds > MAX_RANGE_DAYS * 24 * 60 * 60 {
        return Err(format!("Time range cannot exceed {MAX_RANGE_DAYS} days"));
    }
    Ok(TimeseriesRequest {
        caller_service_name: caller.to_string(),
        callee_service_name: callee.to_string(),
        start_time,
        end_time,
        range_seconds,
        requested_bucket_seconds: js_number(body.get("bucketSeconds")),
    })
}

/// The bucket a series is drawn in. The Dashboard's own is honoured when it
/// is a whole number of seconds from one to 30 days and the range fits in
/// 500 of them, counting one more than the range holds because buckets
/// align to the epoch rather than to the range. Otherwise it is about a
/// 60th of the range, from a minute to a day.
pub fn bucket_seconds_for(range_seconds: i64, requested: f64) -> i64 {
    let picked = ((range_seconds + TARGET_BUCKETS - 1) / TARGET_BUCKETS)
        .clamp(MIN_BUCKET_SECONDS, MAX_BUCKET_SECONDS);
    let honoured = requested.is_finite()
        && requested.fract() == 0.0
        && requested >= 1.0
        && requested <= MAX_REQUESTED_BUCKET_SECONDS as f64
        && (range_seconds as f64 / requested).ceil() + 1.0 <= MAX_RESULT_BUCKETS as f64;
    if honoured {
        requested as i64
    } else {
        picked
    }
}

/// The project, the two services and the range a series is read for.
#[derive(Debug, Clone, Copy)]
pub struct EdgeWindow<'a> {
    /// The project's id.
    pub project_id: &'a str,
    /// The calling service's id.
    pub caller_service_id: &'a str,
    /// The called service's id.
    pub callee_service_id: &'a str,
    /// Where the range starts.
    pub start_time: DateTime<Utc>,
    /// Where the range ends, outside it.
    pub end_time: DateTime<Utc>,
}

/// The spans of `edge`'s project in its range that are still kept, of
/// services. The type is read as `assumeNotNull(primaryEntityType)` so that
/// `idx_service_type` skips the granules of other types.
fn push_window(stmt: &mut Statement, edge: &EdgeWindow<'_>) {
    stmt.push_sql(" FROM SpanItemV3 WHERE projectId = ");
    stmt.push_text_param(edge.project_id, ParamOptions::plain());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(edge.start_time),
    );
    stmt.push_sql(" AND startTime < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(edge.end_time),
    );
    stmt.push_sql(
        " AND retentionDate >= now() AND assumeNotNull(primaryEntityType) = 'OpenTelemetry'",
    );
}

/// How many spans each side holds in the range
/// (`buildServiceDependencyTimeseriesCountSql`): the caller's spans other
/// than internal ones, and the callee's entry spans that have a parent.
pub fn count_statement(edge: &EdgeWindow<'_>) -> Statement {
    let mut stmt = Statement::from_sql("SELECT countIf(primaryEntityId = ");
    stmt.push_text_param(edge.caller_service_id, ParamOptions::plain());
    stmt.push_sql(" AND kind != 'SPAN_KIND_INTERNAL') AS callerCount, countIf(primaryEntityId = ");
    stmt.push_text_param(edge.callee_service_id, ParamOptions::plain());
    stmt.push_sql(
        " AND kind IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER') AND parentSpanId IS NOT NULL AND parentSpanId != '') AS calleeCount",
    );
    push_window(&mut stmt, edge);
    stmt.push_sql(" AND primaryEntityId IN (");
    stmt.push_text_param(edge.caller_service_id, ParamOptions::plain());
    stmt.push_sql(", ");
    stmt.push_text_param(edge.callee_service_id, ParamOptions::plain());
    stmt.push_sql(") AND kind != 'SPAN_KIND_INTERNAL'");
    stmt
}

/// The series (`buildServiceDependencyTimeseriesSql`). Its numbers are the
/// callee's, because they describe how the callee handled the calls: the
/// calls, those with status code 2 (OTel's error), and their mean
/// duration, bucketed by when the callee's span started. Each side reads
/// its most recent spans first and stops at its cap, so a truncated side
/// keeps a contiguous most recent stretch. The join is `GLOBAL`, as a
/// self-join of a distributed table must be across shards.
pub fn series_statement(edge: &EdgeWindow<'_>, bucket_seconds: i64) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT toStartOfInterval(callee.startTime, INTERVAL {bucket_seconds} second) AS bucketStart, count() AS callCount, countIf(callee.statusCode = 2) AS errorCount, avg(callee.durationUnixNano) AS avgDurationNano FROM (SELECT traceId, spanId"
    ));
    push_window(&mut stmt, edge);
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_text_param(edge.caller_service_id, ParamOptions::plain());
    stmt.push_sql(&format!(
        " AND kind != 'SPAN_KIND_INTERNAL' ORDER BY startTime DESC LIMIT {MAX_SPANS_PER_SIDE}) AS caller GLOBAL INNER JOIN (SELECT traceId, parentSpanId, startTime, statusCode, durationUnixNano"
    ));
    push_window(&mut stmt, edge);
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_text_param(edge.callee_service_id, ParamOptions::plain());
    stmt.push_sql(&format!(
        " AND kind IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER') AND parentSpanId IS NOT NULL AND parentSpanId != '' ORDER BY startTime DESC LIMIT {MAX_SPANS_PER_SIDE}) AS callee ON caller.traceId = callee.traceId AND caller.spanId = callee.parentSpanId GROUP BY bucketStart ORDER BY bucketStart LIMIT {MAX_RESULT_BUCKETS}"
    ));
    stmt
}

/// The settings both reads run with: 30 seconds, 2 GB, the interactive
/// tier's read limits, and scans bounded in memory.
fn count_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(QUERY_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        max_memory_usage_bytes: QUERY_MAX_MEMORY_BYTES,
        bound_scan_memory: true,
        tier: Some(QueryGuardrailTier::Interactive),
        ..QuerySettings::default()
    }
}

/// The series' settings. Each side stops at its cap, so the series reads
/// without the tier's row limit (#12263, `stopsAtLimit`).
fn series_settings() -> QuerySettings {
    QuerySettings {
        stops_at_limit: true,
        ..count_settings()
    }
}

/// Whether either side holds more spans than the series reads.
pub fn is_truncated(count_rows: &[Value]) -> bool {
    let count = |key: &str| {
        let number = js_number(count_rows.first().and_then(|row| row.get(key)));
        if number.is_nan() {
            0.0
        } else {
            number
        }
    };
    count("callerCount") > MAX_SPANS_PER_SIDE as f64
        || count("calleeCount") > MAX_SPANS_PER_SIDE as f64
}

/// One bucket of the series. Its start is kept as ClickHouse writes it,
/// with its numbers beside it, and the mean duration is given in
/// milliseconds to two places.
pub fn bucket_of(row: &Value) -> Value {
    let count = |key: &str| {
        let number = js_number(row.get(key));
        js_number_value(if number.is_nan() { 0.0 } else { number })
    };
    let avg_ms = js_number(row.get("avgDurationNano")) / 1_000_000.0;
    let avg_ms = if avg_ms.is_finite() && avg_ms >= 0.0 {
        (avg_ms * 100.0).round() / 100.0
    } else {
        0.0
    };
    let mut bucket = Map::new();
    if let Some(start) = row.get("bucketStart") {
        bucket.insert("bucketStart".to_string(), start.clone());
    }
    bucket.insert("callCount".to_string(), count("callCount"));
    bucket.insert("errorCount".to_string(), count("errorCount"));
    bucket.insert("avgDurationMs".to_string(), js_number_value(avg_ms));
    Value::Object(bucket)
}

/// The fields the services are read by.
fn service_names_select() -> Map<String, Value> {
    object(json!({ "_id": true, "name": true }))
}

/// The id of the project's service named `name` that `props` may read
/// (`ServiceService.findOneBy` of `QueryHelper.findWithSameText(name)`):
/// the same name in any case, without the white space around `name`. The
/// first in the read's own order, as `findOneBy` takes it.
async fn find_service_named(
    service: &PgService,
    project_id: &str,
    name: &str,
    props: &InteractionProps,
) -> Result<Option<String>, DbError> {
    let wanted = ou_config::js::trim(&name.to_lowercase()).to_string();
    let mut query = in_project(project_id);
    query.insert(
        "name".to_string(),
        json!({ "_type": "Search", "value": wanted }),
    );
    let found = service
        .find_by(
            table("Service")?,
            query,
            Some(&service_names_select()),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter(|row| {
            row.get("name")
                .and_then(Value::as_str)
                .is_some_and(|candidate| candidate.to_lowercase() == wanted)
        })
        .find_map(|row| row.get("_id").and_then(relation_id::read)))
}

/// The id of the service named `name`, or the answer that refuses it: Node
/// refuses a name that names none of the services the caller may read.
async fn service_id_named(
    service: &PgService,
    project_id: &str,
    name: &str,
    props: &InteractionProps,
    headers: &RequestHeaders,
) -> Result<String, Response> {
    match find_service_named(service, project_id, name, props).await {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err(thrown(
            ExceptionCode::BadDataException,
            format!("Service \"{name}\" was not found"),
        )),
        Err(err) => Err(db_failure(&err, headers)),
    }
}

/// Whether `props` may read the traces of every one of `service_ids`
/// (`TelemetryReadAccess.getScope(Span, props)`, then
/// `TelemetryReadScopeUtil.isReadable`). That takes a grant over the whole
/// project, or a label or Owned one that reaches the service, and no block
/// on its labels. A company AI tool's service is read only by owners and
/// admins.
async fn may_read_traces_of(
    pool: &sqlx::PgPool,
    props: &InteractionProps,
    project_id: &str,
    service_ids: &[&str],
) -> Result<bool, AnalyticsApiError> {
    if props.is_root || props.is_master_admin {
        return Ok(true);
    }
    let Some(spans) = find_ch_table("SpanItemV3") else {
        return Ok(false);
    };
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.clone())
        .unwrap_or_default();
    let held = HeldPermissions::from_rows(&rows, &[]);
    let allowed: BTreeSet<String> = held.allowed.iter().cloned().collect();
    let blocked: BTreeSet<String> = held.blocked.iter().cloned().collect();
    // The scope leaves a caller the table's own check refuses for that
    // check to refuse; here such a caller reads no one's spans.
    if !may_operate_on_table(&allowed, &blocked, spans, OperationKind::Read) {
        return Ok(false);
    }
    let mut caller = CallerContext {
        tenant_id: Some(project_id.to_string()),
        api_key: props.api_key_id.clone(),
        user_id: props.user_id.clone(),
        can_write: !props.is_read_only_credential,
        ..CallerContext::default()
    };
    caller.permission_rows.insert(project_id.to_string(), rows);
    let scoped = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller, spans, OperationKind::Read)
        .await?;
    let scope = TelemetryReadScope {
        readable_ids: scoped.readable_resource_ids,
        blocked_ids: scoped.blocked_resource_ids,
    };
    Ok(service_ids.iter().all(|id| scope.is_readable(id)))
}

/// `POST /telemetry/service-dependency-timeseries`.
pub async fn post_service_dependency_timeseries(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = match read_body(&body) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    if let Some(refused) = TIMESERIES_CALLER.refuse_caller(&headers, &body) {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props,
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(ExceptionCode::BadDataException, PROJECT_NOT_FOUND);
    };
    let request = match parse_timeseries_request(&body) {
        Ok(request) => request,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    if let Some(refused) = SERVICES_READ.refuse_caller(&headers, &body) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return server_failure(NO_POSTGRES, &headers);
    };
    let service = dashboard_pg_service(pool, &state);
    let caller_service_id = match service_id_named(
        &service,
        &project_id,
        &request.caller_service_name,
        props,
        &headers,
    )
    .await
    {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let callee_service_id = match service_id_named(
        &service,
        &project_id,
        &request.callee_service_name,
        props,
        &headers,
    )
    .await
    {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let bucket_seconds =
        bucket_seconds_for(request.range_seconds, request.requested_bucket_seconds);
    let answer = |truncated: bool, buckets: Vec<Value>| {
        ok(json!({
            "bucketSeconds": bucket_seconds,
            "callerServiceId": caller_service_id,
            "calleeServiceId": callee_service_id,
            "truncated": truncated,
            "buckets": buckets,
        }))
    };
    // A side the caller may not read the traces of is answered as an edge
    // with no calls, as every telemetry read answers for a resource out of
    // its scope.
    match may_read_traces_of(
        pool,
        props,
        &project_id,
        &[&caller_service_id, &callee_service_id],
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return answer(false, Vec::new()),
        Err(err) => return err.into_response_in(ErrorField::Error, request_id_of(&headers)),
    }
    let Some(client) = state.store.clickhouse_client() else {
        return server_failure(NO_CLICKHOUSE, &headers);
    };
    let edge = EdgeWindow {
        project_id: &project_id,
        caller_service_id: &caller_service_id,
        callee_service_id: &callee_service_id,
        start_time: request.start_time,
        end_time: request.end_time,
    };
    // Counted first, so the Dashboard can say the series is partial rather
    // than chart a cut one as whole.
    let counts = match client
        .query_statement_json_values(&count_statement(&edge), &count_settings())
        .await
    {
        Ok(rows) => rows,
        Err(err) => return clickhouse_failure(&err, &headers),
    };
    let rows = match client
        .query_statement_json_values(&series_statement(&edge, bucket_seconds), &series_settings())
        .await
    {
        Ok(rows) => rows,
        Err(err) => return clickhouse_failure(&err, &headers),
    };
    answer(is_truncated(&counts), rows.iter().map(bucket_of).collect())
}

// ============================================================================
// POST /telemetry/service-operational-status
// ============================================================================

/// The names the status request asks about (`serviceNames`): a list that is
/// not empty, of which the texts that are not empty count, up to
/// [`MAX_SERVICE_NAMES`].
pub fn requested_service_names(body: &Value) -> Result<Vec<String>, &'static str> {
    match body.get("serviceNames") {
        Some(Value::Array(names)) if !names.is_empty() => Ok(names
            .iter()
            .filter_map(Value::as_str)
            .filter(|name| !name.is_empty())
            .take(MAX_SERVICE_NAMES)
            .map(str::to_string)
            .collect()),
        _ => Err("serviceNames is required"),
    }
}

/// Incidents or alerts, as the status reads them.
struct ActiveKind {
    /// The table of the records.
    table: &'static str,
    /// The table of their states.
    state_table: &'static str,
    /// The relation to a record's current state.
    current_state: &'static str,
    /// The relation to a record's severity.
    severity: &'static str,
}

const INCIDENTS: ActiveKind = ActiveKind {
    table: "Incident",
    state_table: "IncidentState",
    current_state: "currentIncidentState",
    severity: "incidentSeverity",
};

const ALERTS: ActiveKind = ActiveKind {
    table: "Alert",
    state_table: "AlertState",
    current_state: "currentAlertState",
    severity: "alertSeverity",
};

/// The order of the project's resolved state, read as OneUptime reads it
/// (`getAllIncidentStates` as root, then `ResolvedStateUtil.getResolvedOrder`).
/// It is the place of the first state from the top flagged resolved, and
/// `None` when no state is flagged resolved or the flagged state has no
/// place.
async fn resolved_order(
    service: &PgService,
    state_table: &str,
    project_id: &str,
) -> Result<Option<f64>, DbError> {
    let definition = state_order::state_list_of_table(state_table)
        .ok_or_else(|| DbError::Database(format!("No state list definition for {state_table}")))?;
    let select = object(json!({
        "_id": true,
        "isResolvedState": true,
        "isAcknowledgedState": true,
        "isCreatedState": true,
        "order": true,
        "name": true,
    }));
    let sort = object(json!({ "order": "ASC" }));
    let found = service
        .find_by(
            table(state_table)?,
            in_project(project_id),
            Some(&select),
            Some(&sort),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    Ok(state_order::built_in_row(&rows, "isResolvedState").and_then(|row| row.order))
}

/// An active incident or alert, as the summary reads it (`StatusSource`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusSource {
    /// Its id.
    pub id: Option<String>,
    /// Its title.
    pub title: Option<String>,
    /// Its severity, as read: `name`, `color` and `order`.
    pub severity: Option<Map<String, Value>>,
    /// The services it is linked to.
    pub service_ids: Vec<String>,
}

impl StatusSource {
    /// The record `row`, its severity under `severity`.
    fn of(row: &Map<String, Value>, severity: &str) -> Self {
        Self {
            id: row.get("_id").and_then(relation_id::read),
            title: row.get("title").and_then(Value::as_str).map(str::to_string),
            severity: row.get(severity).and_then(Value::as_object).cloned(),
            service_ids: row
                .get("services")
                .and_then(Value::as_array)
                .map(|services| services.iter().filter_map(relation_id::read).collect())
                .unwrap_or_default(),
        }
    }

    /// Its severity's place as JavaScript compares it: `None` when it has
    /// no severity or the severity no place (`undefined`), `Some(None)` for
    /// a place that is `null`.
    fn order(&self) -> Option<Option<f64>> {
        match self.severity.as_ref()?.get("order")? {
            Value::Null => Some(None),
            Value::Number(order) => Some(order.as_f64()),
            _ => Some(Some(f64::NAN)),
        }
    }

    /// Its severity's text under `key`, when there is one.
    fn severity_text(&self, key: &str) -> Option<String> {
        match self.severity.as_ref()?.get(key)? {
            Value::String(text) => Some(text.clone()),
            // A colour as the wire writes one.
            Value::Object(wire) => wire
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        }
        .filter(|text| !text.is_empty())
    }

    /// The item a status lists for it (`StatusItem`).
    fn item(&self) -> Value {
        json!({
            "id": self.id.clone().unwrap_or_default(),
            "title": self
                .title
                .clone()
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| "Untitled".to_string()),
            "severityName": self.severity_text("name"),
            "severityColor": self.severity_text("color"),
        })
    }
}

/// A service's incidents, or its alerts, summed up (`StatusSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSummary {
    /// How many there are.
    pub count: usize,
    /// The name of the worst severity among them.
    pub worst_severity_name: Option<String>,
    /// That severity's colour.
    pub worst_severity_color: Option<String>,
    /// The first of them.
    pub items: Vec<Value>,
}

/// `summarize`: how many `sources` there are, the worst severity among them
/// and the first [`MAX_ITEMS_PER_SERVICE`] of them. The worst severity has
/// the lowest place; on a tie the first such source in read order wins.
/// The first source counts as the worst until one with a lower place comes
/// along, and a `null` place counts as 0, as JavaScript compares one.
pub fn summarize(sources: &[&StatusSource]) -> StatusSummary {
    let mut worst: Option<&StatusSource> = None;
    for &source in sources {
        let replaces = match worst {
            None => true,
            Some(current) => source.order().is_some_and(|order| {
                order.unwrap_or(0.0) < current.order().flatten().unwrap_or(f64::INFINITY)
            }),
        };
        if replaces {
            worst = Some(source);
        }
    }
    StatusSummary {
        count: sources.len(),
        worst_severity_name: worst.and_then(|source| source.severity_text("name")),
        worst_severity_color: worst.and_then(|source| source.severity_text("color")),
        items: sources
            .iter()
            .take(MAX_ITEMS_PER_SERVICE)
            .map(|source| source.item())
            .collect(),
    }
}

/// The project's active incidents or alerts that `props` may read: those
/// whose current state comes before `resolved_order`.
async fn active_sources(
    service: &PgService,
    kind: &ActiveKind,
    project_id: &str,
    resolved_order: f64,
    props: &InteractionProps,
) -> Result<Vec<StatusSource>, DbError> {
    // A place is a whole number, and is bound as one.
    let below = if resolved_order.fract() == 0.0 {
        js_number_value(resolved_order)
    } else {
        Value::from(resolved_order)
    };
    let mut query = in_project(project_id);
    query.insert(
        kind.current_state.to_string(),
        json!({ "order": { "_type": "LessThan", "value": below } }),
    );
    let mut select = object(json!({
        "_id": true,
        "title": true,
        "services": { "_id": true },
    }));
    select.insert(
        kind.severity.to_string(),
        json!({ "name": true, "color": true, "order": true }),
    );
    let found = service
        .find_by(
            table(kind.table)?,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .map(|row| StatusSource::of(row, kind.severity))
        .collect())
}

/// The project's active records of `kind`, none when its states have no
/// resolved one: "active" means nothing then, and the overlay shows zero
/// rather than failing.
async fn active_of_kind(
    service: &PgService,
    kind: &ActiveKind,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<StatusSource>, DbError> {
    match resolved_order(service, kind.state_table, project_id).await? {
        Some(order) => active_sources(service, kind, project_id, order, props).await,
        None => Ok(Vec::new()),
    }
}

/// `sources` by the services they are linked to, each in read order.
fn by_service(sources: &[StatusSource]) -> HashMap<&str, Vec<&StatusSource>> {
    let mut grouped: HashMap<&str, Vec<&StatusSource>> = HashMap::new();
    for source in sources {
        for service_id in &source.service_ids {
            grouped.entry(service_id.as_str()).or_default().push(source);
        }
    }
    grouped
}

/// The status of each service named in `names` that `props` may read, in
/// the order asked. Names are matched in any case, because the map writes
/// its names in lower case while `Service` rows keep theirs.
async fn operational_statuses(
    service: &PgService,
    project_id: &str,
    names: &[String],
    props: &InteractionProps,
) -> Result<Vec<Value>, DbError> {
    let services = service
        .find_by(
            table("Service")?,
            in_project(project_id),
            Some(&service_names_select()),
            None,
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await?;
    // A later row of the same name takes the earlier one's place.
    let mut by_lower_name: HashMap<String, String> = HashMap::new();
    for row in &services.rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        if let (Some(name), Some(id)) = (name, row.get("_id").and_then(relation_id::read)) {
            by_lower_name.insert(name.to_lowercase(), id);
        }
    }
    let incidents = active_of_kind(service, &INCIDENTS, project_id, props).await?;
    let alerts = active_of_kind(service, &ALERTS, project_id, props).await?;
    let incidents_by_service = by_service(&incidents);
    let alerts_by_service = by_service(&alerts);
    let summary_of = |grouped: &HashMap<&str, Vec<&StatusSource>>, service_id: &str| {
        summarize(grouped.get(service_id).map_or(&[][..], Vec::as_slice))
    };
    Ok(names
        .iter()
        .filter_map(|requested| {
            let service_id = by_lower_name.get(&requested.to_lowercase())?;
            let incidents = summary_of(&incidents_by_service, service_id);
            let alerts = summary_of(&alerts_by_service, service_id);
            Some(json!({
                "serviceName": requested,
                "serviceId": service_id,
                "activeIncidentCount": incidents.count,
                "worstIncidentSeverityName": incidents.worst_severity_name,
                "worstIncidentSeverityColor": incidents.worst_severity_color,
                "incidents": incidents.items,
                "activeAlertCount": alerts.count,
                "worstAlertSeverityName": alerts.worst_severity_name,
                "worstAlertSeverityColor": alerts.worst_severity_color,
                "alerts": alerts.items,
            }))
        })
        .collect())
}

/// `POST /telemetry/service-operational-status`.
pub async fn post_service_operational_status(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = match read_body(&body) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    if let Some(refused) = STATUS_CALLER.refuse_caller(&headers, &body) {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props,
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(ExceptionCode::BadDataException, PROJECT_NOT_FOUND);
    };
    let names = match requested_service_names(&body) {
        Ok(names) => names,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, refusal),
    };
    if let Some(refused) = SERVICES_READ.refuse_caller(&headers, &body) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return server_failure(NO_POSTGRES, &headers);
    };
    let service = dashboard_pg_service(pool, &state);
    match operational_statuses(&service, &project_id, &names, props).await {
        Ok(services) => ok(json!({ "services": services })),
        Err(err) => db_failure(&err, &headers),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(text: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    #[test]
    fn a_moment_is_read_as_node_reads_one() {
        assert_eq!(
            read_moment(" 2026-01-05T10:00:00+01:00 "),
            at("2026-01-05T09:00:00Z")
        );
        assert_eq!(
            read_moment("2026-01-05T10:00:00.123456Z"),
            at("2026-01-05T10:00:00.123Z")
        );
        assert_eq!(
            read_moment("2026-01-05 10:00:00.987654321"),
            at("2026-01-05T10:00:00.987Z")
        );
        assert_eq!(read_moment("2026-01-05T10:00"), at("2026-01-05T10:00:00Z"));
        assert_eq!(read_moment("2026-01-05T10:00Z"), at("2026-01-05T10:00:00Z"));
        assert_eq!(
            read_moment("2026-01-05T10:00+02:00"),
            at("2026-01-05T08:00:00Z")
        );
        assert_eq!(read_moment("2026-01-05"), at("2026-01-05T00:00:00Z"));
        assert_eq!(
            read_moment("Mon, 05 Jan 2026 10:00:00 GMT"),
            at("2026-01-05T10:00:00Z")
        );
        assert_eq!(read_moment("yesterday"), None);
        assert_eq!(read_moment(""), None);
    }

    #[test]
    fn numbers_are_read_as_javascript_reads_them() {
        assert_eq!(js_number(Some(&json!(120))), 120.0);
        assert_eq!(js_number(Some(&json!(" 90 "))), 90.0);
        assert_eq!(js_number(Some(&json!("0x10"))), 16.0);
        assert_eq!(js_number(Some(&json!(""))), 0.0);
        assert_eq!(js_number(Some(&json!(null))), 0.0);
        assert_eq!(js_number(Some(&json!(true))), 1.0);
        assert_eq!(js_number(Some(&json!([300]))), 300.0);
        assert_eq!(js_number(Some(&json!(["300"]))), 300.0);
        assert_eq!(js_number(Some(&json!("-Infinity"))), f64::NEG_INFINITY);
        for unread in [
            json!("inf"),
            json!("nan"),
            json!("--5"),
            json!("-0x10"),
            json!("1_000"),
            json!([1, 2]),
            json!([true]),
            json!({}),
        ] {
            assert!(js_number(Some(&unread)).is_nan(), "{unread}");
        }
        assert!(js_number(None).is_nan());
        assert_eq!(js_number_value(12.0), json!(12));
        assert_eq!(js_number_value(12.34), json!(12.34));
        assert_eq!(js_number_value(-0.0), json!(0));
        assert_eq!(js_number_value(f64::NAN), Value::Null);
    }

    #[test]
    fn a_series_request_is_refused_in_nodes_words() -> Result<(), String> {
        let refusal = |body: Value| parse_timeseries_request(&body).err();
        let names = "callerServiceName and calleeServiceName are required";
        assert_eq!(refusal(json!({})).as_deref(), Some(names));
        assert_eq!(
            refusal(json!({ "callerServiceName": "api", "calleeServiceName": "" })).as_deref(),
            Some(names)
        );
        assert_eq!(
            refusal(json!({ "callerServiceName": "api", "calleeServiceName": 5 })).as_deref(),
            Some(names)
        );
        let named = |extra: Value| {
            let mut body = json!({ "callerServiceName": "api", "calleeServiceName": "db" });
            if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
                body.extend(extra);
            }
            body
        };
        assert_eq!(
            refusal(named(json!({}))).as_deref(),
            Some("startTime is required")
        );
        assert_eq!(
            refusal(named(json!({ "startTime": 5 }))).as_deref(),
            Some("startTime is required")
        );
        assert_eq!(
            refusal(named(json!({ "startTime": "soon" }))).as_deref(),
            Some("startTime is not a valid date")
        );
        assert_eq!(
            refusal(named(json!({ "startTime": "2026-01-05T10:00:00Z" }))).as_deref(),
            Some("endTime is required")
        );
        assert_eq!(
            refusal(named(json!({
                "startTime": "2026-01-05T10:00:00Z",
                "endTime": "2026-01-05T10:00:00Z",
            })))
            .as_deref(),
            Some("endTime must be after startTime")
        );
        // 93 days and a millisecond is a second too many; 93 days is not.
        assert_eq!(
            refusal(named(json!({
                "startTime": "2026-01-01T00:00:00Z",
                "endTime": "2026-04-04T00:00:00.001Z",
            })))
            .as_deref(),
            Some("Time range cannot exceed 93 days")
        );
        let request = parse_timeseries_request(&named(json!({
            "startTime": "2026-01-01T00:00:00Z",
            "endTime": "2026-04-04T00:00:00Z",
        })))?;
        assert_eq!(request.range_seconds, 93 * 24 * 60 * 60);
        assert!(request.requested_bucket_seconds.is_nan());

        let request = parse_timeseries_request(&named(json!({
            "startTime": "2026-01-05T10:00:00Z",
            "endTime": "2026-01-05T11:00:00.001Z",
            "bucketSeconds": "120",
        })))?;
        assert_eq!(request.range_seconds, 3601);
        assert_eq!(request.requested_bucket_seconds, 120.0);
        assert_eq!(
            request.start_time,
            Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0)
                .single()
                .ok_or("start")?
        );
        Ok(())
    }

    #[test]
    fn the_bucket_is_the_dashboards_when_it_fits_and_about_a_60th_otherwise() {
        // An hour: a minute a bucket.
        assert_eq!(bucket_seconds_for(3600, f64::NAN), 60);
        // A minute: never below a minute.
        assert_eq!(bucket_seconds_for(60, f64::NAN), 60);
        // A day: 24 minutes.
        assert_eq!(bucket_seconds_for(86_400, f64::NAN), 1440);
        // 93 days: never above a day.
        assert_eq!(bucket_seconds_for(93 * 86_400, f64::NAN), 86_400);
        // Rounded up.
        assert_eq!(bucket_seconds_for(3661, f64::NAN), 62);
        // The Dashboard's own, a whole number from a second to 30 days.
        assert_eq!(bucket_seconds_for(3600, 300.0), 300);
        assert_eq!(bucket_seconds_for(3600, 10.0), 10);
        assert_eq!(bucket_seconds_for(3600, 30.5), 60);
        assert_eq!(bucket_seconds_for(3600, 0.0), 60);
        assert_eq!(bucket_seconds_for(3600, -60.0), 60);
        assert_eq!(bucket_seconds_for(3600, f64::INFINITY), 60);
        assert_eq!(
            bucket_seconds_for(3600, (MAX_REQUESTED_BUCKET_SECONDS + 1) as f64),
            60
        );
        // ...as long as the series stays within 500 buckets, one spare.
        assert_eq!(bucket_seconds_for(499 * 60, 60.0), 60);
        assert_eq!(bucket_seconds_for(499 * 60 + 1, 60.0), 500);
    }

    fn edge() -> EdgeWindow<'static> {
        EdgeWindow {
            project_id: "p'1",
            caller_service_id: "caller",
            callee_service_id: "callee",
            start_time: Utc
                .timestamp_opt(1_767_607_200, 0)
                .single()
                .unwrap_or_default(),
            end_time: Utc
                .timestamp_opt(1_767_610_800, 0)
                .single()
                .unwrap_or_default(),
        }
    }

    #[test]
    fn the_reads_bind_what_the_request_names() {
        let count = count_statement(&edge());
        assert!(count
            .sql
            .starts_with("SELECT countIf(primaryEntityId = {p0:String}"));
        assert!(count
            .sql
            .contains(" FROM SpanItemV3 WHERE projectId = {p2:String}"));
        assert!(count.sql.contains("startTime >= {p3:DateTime64(9)}"));
        assert!(count.sql.contains("startTime < {p4:DateTime64(9)}"));
        assert!(count
            .sql
            .contains("assumeNotNull(primaryEntityType) = 'OpenTelemetry'"));
        assert!(count.sql.ends_with(
            "primaryEntityId IN ({p5:String}, {p6:String}) AND kind != 'SPAN_KIND_INTERNAL'"
        ));
        assert!(!count.sql.contains("p'1"));
        assert_eq!(count.params.get("p2").map(String::as_str), Some("p'1"));
        assert_eq!(
            count.params.get("p3").map(String::as_str),
            Some("2026-01-05 10:00:00.000000000")
        );

        let series = series_statement(&edge(), 120);
        assert!(series.sql.starts_with(
            "SELECT toStartOfInterval(callee.startTime, INTERVAL 120 second) AS bucketStart"
        ));
        assert!(series
            .sql
            .contains("LIMIT 500000) AS caller GLOBAL INNER JOIN"));
        assert!(series.sql.contains(
            "ON caller.traceId = callee.traceId AND caller.spanId = callee.parentSpanId GROUP BY bucketStart ORDER BY bucketStart LIMIT 500"
        ));
        assert_eq!(series.params.get("p3").map(String::as_str), Some("caller"));
        assert_eq!(series.params.get("p7").map(String::as_str), Some("callee"));
        let settings = series_settings().to_sql_clause();
        assert!(settings.contains("max_execution_time = 30"));
        assert!(settings.contains("max_memory_usage = 2000000000"));
        assert!(!count_settings().stops_at_limit);
    }

    #[test]
    fn a_bucket_is_passed_on_as_node_passes_it() {
        assert_eq!(
            bucket_of(&json!({
                "bucketStart": "2026-01-05 10:00:00.000000000",
                "callCount": "12",
                "errorCount": "3",
                "avgDurationNano": 12_345_678.9,
            })),
            json!({
                "bucketStart": "2026-01-05 10:00:00.000000000",
                "callCount": 12,
                "errorCount": 3,
                "avgDurationMs": 12.35,
            })
        );
        assert_eq!(
            bucket_of(&json!({
                "bucketStart": "2026-01-05 10:02:00.000000000",
                "callCount": "x",
                "avgDurationNano": null,
            })),
            json!({
                "bucketStart": "2026-01-05 10:02:00.000000000",
                "callCount": 0,
                "errorCount": 0,
                "avgDurationMs": 0,
            })
        );
        assert_eq!(
            bucket_of(&json!({ "avgDurationNano": -5 }))["avgDurationMs"],
            json!(0)
        );
        assert!(!is_truncated(&[]));
        assert!(!is_truncated(&[
            json!({ "callerCount": "500000", "calleeCount": "2" })
        ]));
        assert!(is_truncated(&[
            json!({ "callerCount": "1", "calleeCount": "500001" })
        ]));
    }

    fn source(order: Option<Value>, name: &str) -> StatusSource {
        let mut severity = object(json!({ "name": name, "color": format!("#{name}") }));
        if let Some(order) = order {
            severity.insert("order".to_string(), order);
        }
        StatusSource {
            id: Some(format!("id-{name}")),
            title: Some(format!("Title {name}")),
            severity: Some(severity),
            service_ids: vec!["s".to_string()],
        }
    }

    #[test]
    fn the_worst_severity_is_found_as_node_finds_it() {
        let minor = source(Some(json!(3)), "minor");
        let critical = source(Some(json!(1)), "critical");
        let also_critical = source(Some(json!(1)), "alsocritical");
        let summary = summarize(&[&minor, &critical, &also_critical]);
        assert_eq!(summary.count, 3);
        assert_eq!(summary.worst_severity_name.as_deref(), Some("critical"));
        assert_eq!(summary.worst_severity_color.as_deref(), Some("#critical"));

        // The first is the worst until a lower place comes along; one with
        // no place never replaces it, and a null place counts as 0.
        let unplaced = source(None, "unplaced");
        assert_eq!(
            summarize(&[&unplaced, &minor])
                .worst_severity_name
                .as_deref(),
            Some("minor")
        );
        assert_eq!(
            summarize(&[&minor, &unplaced])
                .worst_severity_name
                .as_deref(),
            Some("minor")
        );
        let null_place = source(Some(Value::Null), "nullplace");
        assert_eq!(
            summarize(&[&critical, &null_place])
                .worst_severity_name
                .as_deref(),
            Some("nullplace")
        );
        let no_severity = StatusSource {
            id: None,
            title: Some(String::new()),
            severity: None,
            service_ids: Vec::new(),
        };
        let summary = summarize(&[&no_severity]);
        assert_eq!(summary.worst_severity_name, None);
        assert_eq!(
            summary.items,
            vec![
                json!({ "id": "", "title": "Untitled", "severityName": null, "severityColor": null })
            ]
        );
        assert_eq!(summarize(&[]).count, 0);

        let many: Vec<StatusSource> = (0..7)
            .map(|i| source(Some(json!(i)), &format!("s{i}")))
            .collect();
        let refs: Vec<&StatusSource> = many.iter().collect();
        let summary = summarize(&refs);
        assert_eq!(summary.count, 7);
        assert_eq!(summary.items.len(), MAX_ITEMS_PER_SERVICE);
        assert_eq!(summary.items[0]["title"], json!("Title s0"));
    }

    #[test]
    fn the_names_asked_about_are_read_as_node_reads_them() {
        assert_eq!(
            requested_service_names(&json!({})),
            Err("serviceNames is required")
        );
        assert_eq!(
            requested_service_names(&json!({ "serviceNames": [] })),
            Err("serviceNames is required")
        );
        assert_eq!(
            requested_service_names(&json!({ "serviceNames": "api" })),
            Err("serviceNames is required")
        );
        assert_eq!(
            requested_service_names(&json!({ "serviceNames": ["api", "", 5, null, "API"] })),
            Ok(vec!["api".to_string(), "API".to_string()])
        );
        assert_eq!(
            requested_service_names(&json!({ "serviceNames": [5] })),
            Ok(Vec::new())
        );
    }

    #[test]
    fn failure_and_helper_responses_cover_timeout_and_table_lookups() {
        let headers = RequestHeaders::anonymous(axum::http::HeaderMap::new());
        assert_eq!(
            server_failure("boom", &headers).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let timeout_err = ClickHouseError::Timeout("exceeded".into());
        assert_eq!(
            clickhouse_failure(&timeout_err, &headers).status(),
            StatusCode::GATEWAY_TIMEOUT
        );
        let other_err = ClickHouseError::Http("500 internal".into());
        assert_eq!(
            clickhouse_failure(&other_err, &headers).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(ok(json!({"ok": true})).status(), StatusCode::OK);
        assert!(object(json!("not-object")).is_empty());
        assert_eq!(object(json!({"a": 1})).len(), 1);
        assert!(table("Service").is_ok());
        assert!(table("DefinitelyUnknownTable").is_err());
        assert_eq!(in_project("p1").get("projectId"), Some(&json!("p1")));
    }
}
