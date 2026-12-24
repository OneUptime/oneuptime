//! `POST /security-case/entity-activity` (`SecurityCaseAPI`, `9d77202ce4e`): how active some
//! values - a case's entities - have been in the project's security events over a window
//! ([`observable_activity`]), for the case page's entity panel: for each value, how many events
//! and how many findings named it, the worst severity among them, and when it was first and last
//! seen. Read as the caller: only the events of the sources their role reads security events of
//! (`TelemetryReadAccess.getServiceFilter`).

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Envelope};
use crate::security_data::SECURITY_EVENT_READER;
use crate::security_data_hooks::common::date_text;
use crate::state::PlatformDomainState;
use crate::telemetry_reads::service_filter_of;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, Utc};
use ou_analytics_api::entity_activity::{
    observable_activity, ObservableActivity, OBSERVABLE_ACTIVITY_MAX_VALUES,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// The longest window a lookup reads, in hours (`ENTITY_ACTIVITY_MAX_HOURS`): 30 days.
pub(crate) const ENTITY_ACTIVITY_MAX_HOURS: i64 = 30 * 24;

/// The window a lookup reads when it names none, in hours: a week.
pub(crate) const ENTITY_ACTIVITY_DEFAULT_HOURS: i64 = 24 * 7;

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
        SECURITY_EVENT_READER,
        Envelope::Thrown,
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
    let Some(pool) = state.store.pg_pool() else {
        return PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: "The project's database is not reachable.".to_string(),
        }
        .into_response();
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
            return PlatformError::thrown_read(refused).into_response();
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
        Ok(activity) => {
            let activity: Vec<Value> = activity.iter().map(told).collect();
            Json(json!({ "hours": hours, "activity": activity })).into_response()
        }
        Err(why) => {
            PlatformError::ThrownInternal(format!("Security events could not be read: {why}"))
                .into_response()
        }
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

/// One value's activity, as the panel reads it.
fn told(activity: &ObservableActivity) -> Value {
    json!({
        "value": activity.value,
        "eventCount": activity.event_count,
        "findingCount": activity.finding_count,
        "maxSeverityId": activity.max_severity_id,
        "firstSeen": activity.first_seen.map(date_text),
        "lastSeen": activity.last_seen.map(date_text),
    })
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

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
    fn a_value_s_activity_is_told_as_the_panel_reads_it() {
        let seen = ObservableActivity {
            value: "web-1".to_string(),
            event_count: 12,
            finding_count: 0,
            max_severity_id: 4,
            first_seen: DateTime::from_timestamp(1_792_054_800, 0),
            last_seen: None,
        };
        assert_eq!(
            told(&seen),
            json!({
                "value": "web-1",
                "eventCount": 12,
                "findingCount": 0,
                "maxSeverityId": 4,
                "firstSeen": "2026-10-15T09:00:00.000Z",
                "lastSeen": null,
            })
        );
    }
}
