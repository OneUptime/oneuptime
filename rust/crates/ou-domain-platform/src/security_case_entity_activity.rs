//! `POST /security-case/entity-activity` (`SecurityCaseAPI`, `SecurityEventService
//! .findObservableActivity`, `9d77202ce4e`): how active some values - a case's entities - have
//! been in the project's security events over a window, for the case page's entity panel: for
//! each value, how many events and how many findings named it, the worst severity among them, and
//! when it was first and last seen. Read as the caller: only the events of the sources their role
//! reads security events of (`TelemetryReadAccess.getServiceFilter`).

use crate::caller::RequestHeaders;
use crate::security_data::READING_SECURITY_EVENTS;
use crate::security_data_hooks::common::date_text;
use crate::state::PlatformDomainState;
use crate::telemetry_reads::service_filter_of;
use crate::unserved::first_refusal;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// The longest window a lookup reads, in hours (`ENTITY_ACTIVITY_MAX_HOURS`): 30 days.
pub const ENTITY_ACTIVITY_MAX_HOURS: i64 = 30 * 24;

/// The window a lookup reads when it names none, in hours: a week.
pub const ENTITY_ACTIVITY_DEFAULT_HOURS: i64 = 24 * 7;

/// The most values one lookup reads (`OBSERVABLE_ACTIVITY_MAX_VALUES`).
pub const OBSERVABLE_ACTIVITY_MAX_VALUES: usize = 50;

/// How long the read may take, a person waiting (`maxExecutionTimeInSeconds`).
const ACTIVITY_READ_SECONDS: u32 = 30;

/// `POST /security-case/entity-activity` with `{ values, hours? }`, answered `{ hours, activity:
/// [{ value, eventCount, findingCount, maxSeverityId, firstSeen, lastSeen }] }`.
pub(crate) async fn post_entity_activity(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        READING_SECURITY_EVENTS.checks,
        READING_SECURITY_EVENTS.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    // A server without the database to read whose events the caller reads says it does not
    // serve the lookup.
    let Some(pool) = state.store.pg_pool() else {
        return READING_SECURITY_EVENTS
            .answer_with_state(&state, &headers, &no_params, &body)
            .await;
    };
    let project_id = props.normalized_tenant_id().unwrap_or_default();
    let values = read_values(body.get("values"));
    let hours = read_whole_number(
        body.get("hours"),
        ENTITY_ACTIVITY_DEFAULT_HOURS,
        1,
        ENTITY_ACTIVITY_MAX_HOURS,
    );
    // The sources of the events the caller's role reads.
    let services = match service_filter_of(Some(pool), &props, "SecurityEventItemV1", None).await {
        Ok(services) => services,
        Err(refused) => {
            return PlatformError::Thrown {
                code: refused.exception_code(),
                message: refused.to_string(),
            }
            .into_response()
        }
    };
    let Some(clickhouse) = state.store.clickhouse_client() else {
        return PlatformError::ServiceUnavailable {
            message: "Security event storage is not reachable from this server, so how active these values have been cannot be read yet.".to_string(),
            retry_after_secs: None,
        }
        .into_response();
    };
    let end = Utc::now();
    match observable_activity(
        clickhouse,
        &project_id,
        &values,
        (end - Duration::hours(hours), end),
        &services,
    )
    .await
    {
        Ok(activity) => Json(json!({ "hours": hours, "activity": activity })).into_response(),
        Err(message) => PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message,
        }
        .into_response(),
    }
}

/// The values a lookup names: texts that are not blank, the first fifty.
fn read_values(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .take(OBSERVABLE_ACTIVITY_MAX_VALUES)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A whole number a body names, as a number or its text, held between `min` and `max`;
/// `fallback` when it names none (`readWholeNumber`).
fn read_whole_number(value: Option<&Value>, fallback: i64, min: i64, max: i64) -> i64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            Some(text.trim().parse::<f64>().unwrap_or(f64::NAN))
        }
        _ => None,
    };
    match number {
        // Held to the bounds before it is made whole, so no number is too large for it.
        Some(number) if number.is_finite() => number.trunc().clamp(min as f64, max as f64) as i64,
        _ => fallback,
    }
}

/// A whole number of a row ClickHouse returned: a 64-bit one is written as text.
fn number_of(row: &Value, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// A time ClickHouse returned ("2026-10-14 09:00:00.000000000", in UTC), as the answer writes
/// it; none for none.
fn time_of(row: &Value, key: &str) -> Value {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|text| NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%.f").ok())
        .map(|at| DateTime::<Utc>::from_naive_utc_and_offset(at, Utc))
        .map_or(Value::Null, |at| json!(date_text(at)))
}

/// How the project's security events of the sources `services` lets the caller read named each
/// of `values` over `window`, the busiest first, at most fifty
/// (`SecurityEventService.findObservableActivity`). Values are matched as stored.
async fn observable_activity(
    clickhouse: &ClickHouseClient,
    project_id: &str,
    values: &[String],
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    services: &TelemetryServiceFilter,
) -> Result<Vec<Value>, String> {
    let mut wanted: Vec<String> = Vec::new();
    for value in values {
        let value = value.trim();
        if !value.is_empty() && !wanted.iter().any(|known| known == value) {
            wanted.push(value.to_string());
        }
    }
    wanted.truncate(OBSERVABLE_ACTIVITY_MAX_VALUES);
    if wanted.is_empty() || services.denies_all() {
        return Ok(Vec::new());
    }
    let mut statement = Statement::from_sql(
        "SELECT observable AS value, count() AS eventCount, \
         countIf(classUid IN (2004, 2005)) AS findingCount, max(severityId) AS maxSeverityId, \
         min(time) AS firstSeen, max(time) AS lastSeen FROM ",
    );
    statement.push_identifier(clickhouse.database());
    statement
        .push_sql(".SecurityEventItemV1 ARRAY JOIN observables AS observable WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    statement.push_sql(" AND hasAny(observables, ");
    statement.push_text_array_param(&wanted, ParamOptions::plain());
    statement.push_sql(") AND has(");
    statement.push_text_array_param(&wanted, ParamOptions::plain());
    statement.push_sql(", observable)");
    services.append_to_statement(&mut statement, "primaryEntityId");
    statement.push_sql(&format!(
        " GROUP BY value ORDER BY eventCount DESC LIMIT {OBSERVABLE_ACTIVITY_MAX_VALUES}"
    ));
    let settings = QuerySettings {
        max_execution_time_secs: Some(ACTIVITY_READ_SECONDS),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(&statement, &settings)
        .await
        .map_err(|error| format!("Security events could not be read: {error}"))?;
    Ok(rows
        .iter()
        .map(|row| {
            json!({
                "value": row.get("value").and_then(Value::as_str).unwrap_or_default(),
                "eventCount": number_of(row, "eventCount"),
                "findingCount": number_of(row, "findingCount"),
                "maxSeverityId": number_of(row, "maxSeverityId"),
                "firstSeen": time_of(row, "firstSeen"),
                "lastSeen": time_of(row, "lastSeen"),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_a_whole_number_of_hours_held_to_thirty_days() {
        let read =
            |value: Value| read_whole_number(Some(&value), 168, 1, ENTITY_ACTIVITY_MAX_HOURS);
        assert_eq!(read(json!(24)), 24);
        assert_eq!(read(json!("48")), 48);
        assert_eq!(read(json!(2.9)), 2);
        assert_eq!(read(json!(0)), 1);
        assert_eq!(read(json!(100_000)), 720);
        assert_eq!(read(json!(1e300)), 720);
        assert_eq!(read(json!("a week")), 168);
        assert_eq!(read(json!("  ")), 168);
        assert_eq!(read(json!(null)), 168);
        assert_eq!(read_whole_number(None, 168, 1, 720), 168);
    }

    #[test]
    fn a_lookup_names_at_most_fifty_values_that_are_not_blank() {
        let many: Vec<Value> = (0..60)
            .map(|index| json!(format!("host-{index}")))
            .collect();
        let mut asked = vec![json!(" "), json!(7), json!("web-1")];
        asked.extend(many);
        let values = read_values(Some(&Value::Array(asked)));
        assert_eq!(values.len(), OBSERVABLE_ACTIVITY_MAX_VALUES);
        assert_eq!(values.first().map(String::as_str), Some("web-1"));
        assert!(read_values(Some(&json!("web-1"))).is_empty());
    }

    #[test]
    fn a_row_s_numbers_and_times_are_read_as_clickhouse_writes_them() {
        let row = json!({
            "eventCount": "12",
            "maxSeverityId": 4,
            "firstSeen": "2026-10-14 09:00:00.000000000",
        });
        assert_eq!(number_of(&row, "eventCount"), 12);
        assert_eq!(number_of(&row, "maxSeverityId"), 4);
        assert_eq!(number_of(&row, "findingCount"), 0);
        assert_eq!(
            time_of(&row, "firstSeen"),
            json!("2026-10-14T09:00:00.000Z")
        );
        assert_eq!(time_of(&row, "lastSeen"), Value::Null);
    }
}
