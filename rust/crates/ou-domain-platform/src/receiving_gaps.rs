//! `POST /api/receiving-gaps` (`ReceivingGapsAPI`, issue #2825): when this
//! OneUptime instance was not receiving data, over a window a chart shows.
//!
//! The host, Docker host, Podman host and Kubernetes cluster overviews draw
//! availability from the heartbeat their agents send. A stretch with no
//! heartbeat used to read as "down" even when OneUptime itself was
//! restarting, being upgraded or catching up on its ingest queue. These are
//! those stretches ([`ReceivingCoverage`]), so the charts can show them as
//! "not monitored" and leave them out of the uptime percentage.
//!
//! The answer is about the instance, not about a project's data. It is
//! still given only to someone signed in to a project who may read that
//! project's metrics, the data the gaps explain.
//!
//! [`ReceivingCoverage`]: ou_monitor::receiving_coverage::ReceivingCoverage

use crate::caller_guard::{CallerGuard, Check, Holding, Model};
use crate::service_map_details::read_moment;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_monitor::receiving_coverage::{normalize_gaps, ReceivingGap, ReceivingGapReason};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The longest window that can be asked about: the longest range the charts
/// offer, with room to spare (`MAX_RECEIVING_GAPS_WINDOW_IN_DAYS`).
pub const MAX_RECEIVING_GAPS_WINDOW_IN_DAYS: i64 = 400;

const NOT_READ: &str =
    "It could not be read when OneUptime was not receiving data. Please try again.";

/// The furthest from the epoch a JavaScript `Date` reaches, in milliseconds.
const MAX_JS_DATE_MS: f64 = 8.64e15;

/// Who may ask: someone signed in, or holding a key, who names a project
/// and may read its metrics.
static RECEIVING_GAPS_CALLER: CallerGuard = CallerGuard::thrown(&[
    Check::Credentials,
    Check::ProjectInRequest,
    Check::Holds(
        Holding::ModelRead(Model::Analytics("MetricItemV3")),
        "You do not have permission to read metrics for this project.",
    ),
]);

fn bad_data(message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
    .into_response()
}

/// What `new Date(value)` makes of a body value (`readDate`): a number is
/// milliseconds since the epoch, its fraction dropped; a text is read as a
/// date is. Anything else is missing.
fn read_date(value: Option<&Value>, name: &str) -> Result<DateTime<Utc>, String> {
    let at = match value {
        Some(Value::String(text)) => read_moment(text),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|ms| ms.is_finite() && ms.abs() <= MAX_JS_DATE_MS)
            .and_then(|ms| DateTime::from_timestamp_millis(ms.trunc() as i64)),
        _ => return Err(format!("{name} is required.")),
    };
    at.ok_or_else(|| format!("{name} is not a valid date."))
}

/// The window `body` asks about, refused in Node's words when it is no
/// window or longer than [`MAX_RECEIVING_GAPS_WINDOW_IN_DAYS`].
pub fn requested_window(body: &Value) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let starts_at = read_date(body.get("startsAt"), "startsAt")?;
    let ends_at = read_date(body.get("endsAt"), "endsAt")?;
    if ends_at <= starts_at {
        return Err("endsAt must be after startsAt.".to_string());
    }
    if ends_at - starts_at > Duration::days(MAX_RECEIVING_GAPS_WINDOW_IN_DAYS) {
        return Err(format!(
            "The window can be at most {MAX_RECEIVING_GAPS_WINDOW_IN_DAYS} days long."
        ));
    }
    Ok((starts_at, ends_at))
}

/// `ReceivingGapReason`, as Node names it.
const fn reason_name(reason: ReceivingGapReason) -> &'static str {
    match reason {
        ReceivingGapReason::NotReceiving => "NotReceiving",
        ReceivingGapReason::Reconnecting => "Reconnecting",
        ReceivingGapReason::CatchingUp => "CatchingUp",
    }
}

/// `ReceivingGapsUtil.toJSON`: the gaps merged and in order, each with its
/// ends in ISO 8601 to the millisecond and its reason.
pub fn gaps_to_json(gaps: &[ReceivingGap]) -> Vec<Value> {
    let iso = |at: &DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    normalize_gaps(gaps)
        .iter()
        .map(|gap| {
            json!({
                "startsAt": iso(&gap.starts_at),
                "endsAt": iso(&gap.ends_at),
                "reason": reason_name(gap.reason),
            })
        })
        .collect()
}

/// `POST /receiving-gaps`.
pub async fn post_receiving_gaps(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => return bad_data("Invalid JSON body."),
        }
    };
    if let Some(refused) = RECEIVING_GAPS_CALLER.refuse_caller(&headers, &body) {
        return refused;
    }
    let (starts_at, ends_at) = match requested_window(&body) {
        Ok(window) => window,
        Err(refusal) => return bad_data(refusal),
    };
    // Without a PostgreSQL database there is no ledger to read. One that
    // cannot be read is no answer: "never away" would be a wrong one.
    let gaps = match state.receiving_coverage.as_ref() {
        Some(coverage) => {
            coverage
                .get_gaps(starts_at, ends_at, state.config.now())
                .await
        }
        None => Ok(Vec::new()),
    };
    match gaps {
        Ok(gaps) => (StatusCode::OK, Json(json!({ "gaps": gaps_to_json(&gaps) }))).into_response(),
        Err(_) => PlatformError::Refused {
            code: ExceptionCode::ServerException,
            message: NOT_READ.to_string(),
        }
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Result<DateTime<Utc>, String> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .map_err(|err| err.to_string())
    }

    #[test]
    fn a_window_is_read_as_node_reads_one() -> Result<(), String> {
        let refusal = |body: Value| requested_window(&body).err();
        assert_eq!(refusal(json!({})).as_deref(), Some("startsAt is required."));
        assert_eq!(
            refusal(json!({ "startsAt": null })).as_deref(),
            Some("startsAt is required.")
        );
        assert_eq!(
            refusal(json!({ "startsAt": true })).as_deref(),
            Some("startsAt is required.")
        );
        assert_eq!(
            refusal(json!({ "startsAt": "" })).as_deref(),
            Some("startsAt is not a valid date.")
        );
        assert_eq!(
            refusal(json!({ "startsAt": 9.0e15 })).as_deref(),
            Some("startsAt is not a valid date.")
        );
        assert_eq!(
            refusal(json!({ "startsAt": "2026-01-05T10:00:00.000Z" })).as_deref(),
            Some("endsAt is required.")
        );
        assert_eq!(
            refusal(json!({
                "startsAt": "2026-01-05T10:00:00.000Z",
                "endsAt": "later",
            }))
            .as_deref(),
            Some("endsAt is not a valid date.")
        );
        assert_eq!(
            refusal(json!({
                "startsAt": "2026-01-05T10:00:00.000Z",
                "endsAt": "2026-01-05T10:00:00.000Z",
            }))
            .as_deref(),
            Some("endsAt must be after startsAt.")
        );
        assert_eq!(
            refusal(json!({
                "startsAt": "2025-01-01T00:00:00.000Z",
                "endsAt": "2026-02-05T00:00:00.001Z",
            }))
            .as_deref(),
            Some("The window can be at most 400 days long.")
        );
        // 400 days exactly, and a number of milliseconds since the epoch.
        assert_eq!(
            requested_window(&json!({
                "startsAt": "2025-01-01T00:00:00.000Z",
                "endsAt": "2026-02-05T00:00:00.000Z",
            }))?,
            (at("2025-01-01T00:00:00Z")?, at("2026-02-05T00:00:00Z")?)
        );
        assert_eq!(
            requested_window(&json!({
                "startsAt": 1_767_607_200_000.9_f64,
                "endsAt": "2026-01-05T11:00:00.001+01:00",
            }))?,
            (at("2026-01-05T10:00:00Z")?, at("2026-01-05T10:00:00.001Z")?)
        );
        Ok(())
    }

    #[test]
    fn the_gaps_are_written_as_node_writes_them() -> Result<(), String> {
        let gap = |from: &str, to: &str, reason| -> Result<ReceivingGap, String> {
            Ok(ReceivingGap {
                starts_at: at(from)?,
                ends_at: at(to)?,
                reason,
            })
        };
        let gaps = [
            gap(
                "2026-01-05T11:00:00Z",
                "2026-01-05T11:30:00.5Z",
                ReceivingGapReason::CatchingUp,
            )?,
            gap(
                "2026-01-05T10:00:00Z",
                "2026-01-05T10:10:00Z",
                ReceivingGapReason::NotReceiving,
            )?,
        ];
        assert_eq!(
            gaps_to_json(&gaps),
            vec![
                json!({
                    "startsAt": "2026-01-05T10:00:00.000Z",
                    "endsAt": "2026-01-05T10:10:00.000Z",
                    "reason": "NotReceiving",
                }),
                json!({
                    "startsAt": "2026-01-05T11:00:00.000Z",
                    "endsAt": "2026-01-05T11:30:00.500Z",
                    "reason": "CatchingUp",
                }),
            ]
        );
        assert_eq!(
            reason_name(ReceivingGapReason::Reconnecting),
            "Reconnecting"
        );
        Ok(())
    }
}
