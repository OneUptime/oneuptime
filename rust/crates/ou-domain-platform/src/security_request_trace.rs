//! Following a security event into its request trace (`SecurityRequestTrace.ts`).
//!
//! Reads the spans and exceptions of up to [`MAX_TRACES_FOLLOWED`] traces in a bounded
//! [`TRACE_WINDOW_IN_MINUTES`] window around a page of events, evaluates each event with
//! [`assess_request_trace`] using the project's trusted proxies (including own load balancers),
//! and enriches each event in place via [`apply_request_assessment`].
//!
//! Failure-tolerant: if ClickHouse cannot be queried, the warning is logged and events are kept as
//! parsed.

use crate::security_trusted_proxies::{read_trusted_proxies, PROXIES_NOT_READ};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use ou_security::log_parsers::client_address_trust::TrustedProxies;
use ou_security::log_parsers::request_outcome::{
    apply_request_assessment, assess_request_trace, request_span_attributes_read,
    RequestTraceAssessment, RequestTraceException, RequestTraceSpan,
};
use ou_security::log_parsers::web_attack::get_sql_injection_markers;
use ou_security::normalized_event::NormalizedEvent;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// Maximum distinct traces followed in one batch (`MAX_TRACES_FOLLOWED`).
pub const MAX_TRACES_FOLLOWED: usize = 200;
/// Maximum spans read per trace (`MAX_SPANS_PER_TRACE`).
pub const MAX_SPANS_PER_TRACE: usize = 100;
/// Maximum exceptions read per trace (`MAX_EXCEPTIONS_PER_TRACE`).
pub const MAX_EXCEPTIONS_PER_TRACE: usize = 5;
/// Minutes before earliest / after latest event time to query spans & exceptions
/// (`TRACE_WINDOW_IN_MINUTES`).
pub const TRACE_WINDOW_IN_MINUTES: i64 = 15;

/// Spans and exceptions belonging to one trace (`SecurityRequestTraceRows`).
#[derive(Debug, Clone, Default)]
pub struct SecurityRequestTraceRows {
    /// Spans of this trace.
    pub spans: Vec<RequestTraceSpan>,
    /// Exceptions of this trace (with `service_id`).
    pub exceptions: Vec<(RequestTraceException, String)>,
}

fn read_text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn read_number(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

fn read_string_map(row: &Value, key: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(obj) = row.get(key).and_then(Value::as_object) else {
        return map;
    };
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        let text = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        map.insert(k.clone(), text);
    }
    map
}

/// Converts a `SpanItemV3` JSON row to [`RequestTraceSpan`] (`toRequestTraceSpan`).
pub fn to_request_trace_span(row: &Value) -> RequestTraceSpan {
    RequestTraceSpan {
        span_id: read_text(row, "spanId"),
        parent_span_id: read_text(row, "parentSpanId"),
        name: read_text(row, "name"),
        kind: read_text(row, "kind"),
        status_code: read_number(row, "statusCode") as i32,
        duration_ms: read_number(row, "durationUnixNano") / 1_000_000.0,
        attributes: read_string_map(row, "attributes"),
    }
}

/// Converts an `ExceptionItemV3` JSON row to `(RequestTraceException, service_id)`
/// (`toRequestTraceException`).
pub fn to_request_trace_exception(row: &Value) -> (RequestTraceException, String) {
    (
        RequestTraceException {
            span_id: read_text(row, "spanId"),
            fingerprint: read_text(row, "fingerprint"),
            exception_type: read_text(row, "exceptionType"),
            message: read_text(row, "message"),
        },
        read_text(row, "primaryEntityId"),
    )
}

/// Distinct non-empty trace IDs across `events`, up to [`MAX_TRACES_FOLLOWED`] (`readTraceIds`).
pub fn read_trace_ids(events: &[NormalizedEvent]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for event in events {
        let id = event.trace_id.as_deref().map(str::trim).unwrap_or("");
        if !id.is_empty() && !ids.iter().any(|existing| existing == id) {
            ids.push(id.to_owned());
        }
        if ids.len() >= MAX_TRACES_FOLLOWED {
            break;
        }
    }
    ids
}

fn spans_statement(
    database: &str,
    project_id: Uuid,
    trace_ids: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let attr_keys: Vec<String> = request_span_attributes_read()
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    let total_limit = MAX_SPANS_PER_TRACE.saturating_mul(trace_ids.len()).max(1);

    let mut stmt = Statement::from_sql(
        "SELECT traceId, spanId, parentSpanId, name, kind, statusCode, durationUnixNano, \
         mapFilter((key, value) -> has(",
    );
    stmt.push_param(ChParamType::ArrayString, to_array_text(&attr_keys));
    stmt.push_sql(", key), attributes) AS attributes FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(from));
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(to));
    stmt.push_sql(" AND traceId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(trace_ids));
    stmt.push_sql(" ORDER BY traceId ASC, startTime ASC LIMIT ");
    stmt.push_param(ChParamType::UInt64, MAX_SPANS_PER_TRACE.to_string());
    stmt.push_sql(" BY traceId LIMIT ");
    stmt.push_param(ChParamType::UInt64, total_limit.to_string());
    stmt
}

fn exceptions_statement(
    database: &str,
    project_id: Uuid,
    trace_ids: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Statement {
    let total_limit = MAX_EXCEPTIONS_PER_TRACE
        .saturating_mul(trace_ids.len())
        .max(1);

    let mut stmt = Statement::from_sql(
        "SELECT traceId, spanId, primaryEntityId, fingerprint, exceptionType, \
         substringUTF8(ifNull(message, ''), 1, 500) AS message, time FROM ",
    );
    stmt.push_identifier(database);
    stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(from));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::String, format_clickhouse_datetime(to));
    stmt.push_sql(" AND traceId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(trace_ids));
    stmt.push_sql(
        " AND retentionDate >= now() AND duplicateOf = '' \
                   ORDER BY traceId ASC, time ASC LIMIT ",
    );
    stmt.push_param(ChParamType::UInt64, MAX_EXCEPTIONS_PER_TRACE.to_string());
    stmt.push_sql(" BY traceId LIMIT ");
    stmt.push_param(ChParamType::UInt64, total_limit.to_string());
    stmt
}

/// Reads the spans and exceptions of `trace_ids` in a [`TRACE_WINDOW_IN_MINUTES`] margin around
/// `[from, to]` (`SecurityRequestTrace.readTraces`).
pub async fn read_traces(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    trace_ids: &[String],
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<HashMap<String, SecurityRequestTraceRows>, String> {
    let mut traces: HashMap<String, SecurityRequestTraceRows> = HashMap::new();
    let bounded: Vec<String> = trace_ids
        .iter()
        .take(MAX_TRACES_FOLLOWED)
        .cloned()
        .collect();
    if bounded.is_empty() {
        return Ok(traces);
    }

    let margin = Duration::minutes(TRACE_WINDOW_IN_MINUTES);
    let window_from = from - margin;
    let window_to = to + margin;

    let spans_stmt = spans_statement(
        clickhouse.database(),
        project_id,
        &bounded,
        window_from,
        window_to,
    );
    let exceptions_stmt = exceptions_statement(
        clickhouse.database(),
        project_id,
        &bounded,
        window_from,
        window_to,
    );

    let settings = QuerySettings::background();
    let (span_rows, exception_rows) = tokio::try_join!(
        clickhouse.query_statement_json_values(&spans_stmt, &settings),
        clickhouse.query_statement_json_values(&exceptions_stmt, &settings),
    )
    .map_err(|e| format!("SecurityRequestTrace ClickHouse read failed: {e}"))?;

    for row in &span_rows {
        let trace_id = read_text(row, "traceId");
        if !trace_id.is_empty() {
            traces
                .entry(trace_id)
                .or_default()
                .spans
                .push(to_request_trace_span(row));
        }
    }

    for row in &exception_rows {
        let trace_id = read_text(row, "traceId");
        if !trace_id.is_empty() {
            traces
                .entry(trace_id)
                .or_default()
                .exceptions
                .push(to_request_trace_exception(row));
        }
    }

    Ok(traces)
}

/// Assesses one event against its trace rows (`SecurityRequestTrace.assess`).
pub fn assess(
    event: &NormalizedEvent,
    rows: Option<&SecurityRequestTraceRows>,
    trusted_proxies: Option<&TrustedProxies>,
) -> Option<RequestTraceAssessment> {
    let rows = rows?;
    if rows.spans.is_empty() && rows.exceptions.is_empty() {
        return None;
    }
    let exceptions: Vec<RequestTraceException> =
        rows.exceptions.iter().map(|(e, _)| e.clone()).collect();
    let sql_markers = get_sql_injection_markers();
    Some(assess_request_trace(
        &rows.spans,
        &exceptions,
        event.span_id.as_deref().unwrap_or(""),
        &sql_markers,
        &event.target_resource,
        trusted_proxies,
    ))
}

/// Follows every event in `events` that carries a `trace_id` into its request trace, enriching
/// them in place (`SecurityRequestTrace.followEvents`). Returns how many events were followed.
///
/// # Errors
///
/// When the traces, or the proxies the project trusts, cannot be read: the events know then only
/// what they say themselves.
pub async fn follow_events(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> Result<usize, String> {
    let trace_ids = read_trace_ids(events);
    if trace_ids.is_empty() {
        return Ok(0);
    }

    let mut min_time: Option<DateTime<Utc>> = None;
    let mut max_time: Option<DateTime<Utc>> = None;
    for event in events.iter() {
        if event
            .trace_id
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
        {
            continue;
        }
        min_time = Some(match min_time {
            Some(cur) if cur <= event.time => cur,
            _ => event.time,
        });
        max_time = Some(match max_time {
            Some(cur) if cur >= event.time => cur,
            _ => event.time,
        });
    }
    let (Some(from), Some(to)) = (min_time, max_time) else {
        return Ok(0);
    };

    let traces = read_traces(clickhouse, project_id, &trace_ids, from, to)
        .await
        .map_err(|error| format!("The traces of the requests could not be read: {error}"))?;

    if traces.is_empty() {
        return Ok(0);
    }

    let (trusted_proxies, are_all_read) = read_trusted_proxies(deps, project_id).await;
    let mut followed = 0usize;

    for event in events.iter_mut() {
        let trace_id = event
            .trace_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if trace_id.is_empty() {
            continue;
        }
        let Some(assessment) = assess(event, traces.get(&trace_id), Some(&trusted_proxies)) else {
            continue;
        };
        apply_request_assessment(event, &assessment);
        followed += 1;
    }

    if are_all_read {
        Ok(followed)
    } else {
        Err(PROXIES_NOT_READ.to_string())
    }
}
