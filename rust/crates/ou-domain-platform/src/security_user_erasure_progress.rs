//! How far each of the project's open Erasure Requests has got (`POST
//! /security-user-erasure-request/progress`, Node's `SecurityUserErasureRequestAPI` and
//! `getErasureProgressLine`), as Security Events > Settings > Erasure Requests says it under a
//! request that reads Erasing.
//!
//! The worker keeps where a request got to in its `progress`, which no role may read: its cursor
//! holds a finding's `_id`. This reads it as the server and answers with the one line the page
//! shows - a step, a pass of the Detection Findings, times, and why a run failed, which the
//! requests' readers read already - never the cursor. It takes the permission to read the
//! requests, reads no body and writes nothing.
//!
//! The line of an Erasing request:
//!
//! - its last run failed: it tries again once its wait is over (ten minutes more for each failed
//!   run), and why it failed;
//! - a pass of the Detection Findings is reading: which pass, the first that changes what names
//!   the person or the final check, and the time of the last finding it read;
//! - every change is applied and nothing names the person: when the final check starts, once no
//!   detection that read the name can still be running;
//! - told, and waiting for ClickHouse to apply it;
//! - claimed, and nothing kept yet.
//!
//! Times only - a finding's time is when it was written, nobody's - and never the finding's id.
//! A time it waits for that has passed reads as now: the next run, within a minute, gets to it.

use crate::caller::RequestHeaders;
use crate::custom_domain_readiness::no_cache_json;
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Unserved};
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The most open requests one answer covers (`SECURITY_USER_ERASURE_PROGRESS_LIMIT`): a project
/// has a few at a time.
pub(crate) const PROGRESS_LIMIT: i64 = 100;

/// How much longer each failed run waits than the one before it (`RETRY_BACKOFF_MS`): 10, 20,
/// 30... minutes.
pub(crate) const RETRY_BACKOFF_MS: i64 = 10 * 60 * 1000;

/// How long after no event names the person the final read of the findings starts
/// (`DETECTION_TURN_SETTLE_MS`): a detection turn's time (`SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS`,
/// twelve minutes) and the grace to finish what is in flight (`JOB_DEADLINE_GRACE_MS`, thirty
/// seconds).
pub(crate) const DETECTION_TURN_SETTLE_MS: i64 = 12 * 60 * 1000 + 30 * 1000;

/// The latest time a JavaScript date holds (8.64e15 ms): a finding's time past it is none.
const LATEST_DATE_MS: u128 = 8_640_000_000_000_000;

/// Who may ask, in Node's order and words; a server without the database to read it from says
/// it does not serve the progress.
pub(crate) static ERASURE_PROGRESS: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityUserErasureRequest",
            "Reading how far an erasure has got takes a role that can read Erasure Requests.",
        ),
    ],
    "Reading how far an erasure has got is not served by this OneUptime server yet.",
);

/// A request filed and not started (`SecurityUserErasureRequestStatus.Pending`).
const PENDING: &str = "Pending";
/// A request started (`SecurityUserErasureRequestStatus.InProgress`).
const IN_PROGRESS: &str = "InProgress";

/// Where an Erasing request is (`SecurityUserErasureStage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Claimed: taking the person out of Postgres and telling ClickHouse.
    Starting,
    /// Told: waiting for ClickHouse to apply what it was told.
    Applying,
    /// Reading the project's Detection Findings, in a pass that changes what names them.
    ReadingFindings,
    /// Every change applied: waiting until no detection that read the name can still run.
    WaitingForFinalCheck,
    /// The last pass of the findings: done once it finds nothing to change.
    FinalCheck,
    /// Its last run failed: it tries again once its wait is over.
    Retrying,
}

impl Stage {
    /// The stage as the page reads it.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Applying => "applying",
            Self::ReadingFindings => "reading-findings",
            Self::WaitingForFinalCheck => "waiting-for-final-check",
            Self::FinalCheck => "final-check",
            Self::Retrying => "retrying",
        }
    }
}

/// One of the project's open requests, as the worker keeps it.
#[derive(Debug, Clone)]
pub(crate) struct OpenRequest {
    /// Its `_id`.
    pub(crate) id: Uuid,
    /// Its `status`.
    pub(crate) status: String,
    /// Where the worker got to (`progress`), whatever the column holds.
    pub(crate) progress: Option<Value>,
    /// How many of its runs failed (`attempts`).
    pub(crate) attempts: Option<i32>,
    /// Why its last run failed (`failureReason`); none, or only spaces, when it did not.
    pub(crate) failure_reason: Option<String>,
    /// When it last changed (`updatedAt`).
    pub(crate) updated_at: Option<DateTime<Utc>>,
}

/// A time as a JavaScript date's ISO 8601 text: milliseconds, and `Z`.
fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time kept as text, read as JavaScript reads it (`readTime`): none when it is no time.
fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str().filter(|text| !text.is_empty())?;
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .ok()
}

/// A count kept, as `readCount` reads it: a whole number above none, else none.
fn read_count(value: Option<&Value>) -> i64 {
    let count = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    if count.is_finite() && count > 0.0 {
        // A count is far below what an i64 holds; one past it is as many as it holds.
        count.trunc().min(i64::MAX as f64) as i64
    } else {
        0
    }
}

/// Nanoseconds since the epoch, as text: what a finding's time is kept as.
fn is_nanoseconds(text: &str) -> bool {
    (1..=20).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// A finding's time, nanoseconds since the epoch as text, as an ISO 8601 time
/// (`nanosecondsToIso`); none when it is none.
fn nanoseconds_to_iso(value: &str) -> Option<String> {
    if !is_nanoseconds(value) {
        return None;
    }
    let milliseconds = value.parse::<u128>().ok()? / 1_000_000;
    if milliseconds > LATEST_DATE_MS {
        return None;
    }
    let milliseconds = i64::try_from(milliseconds).ok()?;
    DateTime::from_timestamp_millis(milliseconds).map(iso)
}

/// A pass of the findings as the progress keeps it (`readPass`).
struct FindingsPass {
    number: i64,
    /// The time of the last finding it read: none before its first.
    after_time: Option<String>,
    is_final: bool,
    has_ended: bool,
}

fn read_pass(value: Option<&Value>) -> Option<FindingsPass> {
    let record = value?.as_object()?;
    read_time(record.get("startedAt"))?;
    // A cursor is a finding's time and its id; the id is never read here.
    let after_time = record
        .get("after")
        .and_then(Value::as_object)
        .filter(|after| {
            after
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !id.is_empty())
        })
        .and_then(|after| after.get("time"))
        .and_then(Value::as_str)
        .filter(|time| is_nanoseconds(time))
        .map(str::to_string);
    Some(FindingsPass {
        number: read_count(record.get("number")).max(1),
        after_time,
        is_final: record.get("isFinal") == Some(&Value::Bool(true)),
        has_ended: read_time(record.get("endedAt")).is_some(),
    })
}

/// A time it waits for, as the page says it: now when it has passed (`notBefore`).
fn not_before(time_ms: i64, now: DateTime<Utc>) -> String {
    let at = time_ms.max(now.timestamp_millis());
    DateTime::from_timestamp_millis(at).map_or_else(|| iso(now), iso)
}

/// The line for an open request (Queued or Erasing), or none for one that is over
/// (`getErasureProgressLine`), as the answer holds it (`progressLineToJSON`).
pub(crate) fn progress_line(request: &OpenRequest, now: DateTime<Utc>) -> Option<Value> {
    let mut line = Map::new();
    line.insert("requestId".to_string(), json!(request.id.to_string()));
    line.insert("status".to_string(), json!(request.status));
    if request.status == PENDING {
        line.insert("stage".to_string(), Value::Null);
        return Some(Value::Object(line));
    }
    if request.status != IN_PROGRESS {
        return None;
    }
    let stage = |line: &mut Map<String, Value>, stage: Stage| {
        line.insert("stage".to_string(), json!(stage.as_str()));
    };

    let failure_reason = request
        .failure_reason
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !failure_reason.is_empty() {
        let updated_ms = request
            .updated_at
            .map_or(0, |updated| updated.timestamp_millis());
        let attempts = i64::from(request.attempts.unwrap_or(0)).max(1);
        stage(&mut line, Stage::Retrying);
        line.insert(
            "retryAt".to_string(),
            json!(not_before(
                updated_ms.saturating_add(attempts.saturating_mul(RETRY_BACKOFF_MS)),
                now
            )),
        );
        line.insert("failureReason".to_string(), json!(failure_reason));
        return Some(Value::Object(line));
    }

    let progress = request.progress.as_ref().and_then(Value::as_object);
    let field = |key: &str| progress.and_then(|progress| progress.get(key));
    let pass = read_pass(field("findings"));
    if let Some(pass) = pass.as_ref().filter(|pass| !pass.has_ended) {
        stage(
            &mut line,
            if pass.is_final {
                Stage::FinalCheck
            } else {
                Stage::ReadingFindings
            },
        );
        line.insert("pass".to_string(), json!(pass.number));
        if let Some(read_up_to) = pass.after_time.as_deref().and_then(nanoseconds_to_iso) {
            line.insert("readUpTo".to_string(), json!(read_up_to));
        }
        return Some(Value::Object(line));
    }
    if pass.is_none() && read_time(field("toldAt")).is_none() {
        stage(&mut line, Stage::Starting);
        return Some(Value::Object(line));
    }
    if let Some(clean_since) = read_time(field("cleanSince")) {
        stage(&mut line, Stage::WaitingForFinalCheck);
        line.insert(
            "finalCheckAt".to_string(),
            json!(not_before(
                clean_since
                    .timestamp_millis()
                    .saturating_add(DETECTION_TURN_SETTLE_MS),
                now
            )),
        );
        return Some(Value::Object(line));
    }
    stage(&mut line, Stage::Applying);
    Some(Value::Object(line))
}

/// The project's open requests, the newest first, as the page lists them
/// (`readProgressLines`). Read as the server: `progress` is no role's.
async fn read_open_requests(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<Vec<OpenRequest>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "status", "progress", "attempts", "failureReason", "updatedAt"
           FROM "SecurityUserErasureRequest"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "status" IN ($2, $3)
           ORDER BY "requestedAt" DESC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(PENDING)
    .bind(IN_PROGRESS)
    .bind(PROGRESS_LIMIT)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(OpenRequest {
                id: row.try_get("_id")?,
                status: row
                    .try_get::<Option<String>, _>("status")?
                    .unwrap_or_default(),
                progress: row.try_get("progress")?,
                attempts: row.try_get("attempts")?,
                failure_reason: row.try_get("failureReason")?,
                updated_at: row.try_get("updatedAt")?,
            })
        })
        .collect()
}

/// `POST /security-user-erasure-request/progress`: `{ requests: [line] }`, a line for each of the
/// project's open requests.
pub(crate) async fn post_progress(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        ERASURE_PROGRESS.checks,
        ERASURE_PROGRESS.envelope,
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
    let project = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok());
    let (Some(pool), Some(project)) = (state.store.pg_pool(), project) else {
        return ERASURE_PROGRESS
            .answer_with_state(&state, &headers, &no_params, &body)
            .await;
    };
    let requests = match read_open_requests(pool, project).await {
        Ok(requests) => requests,
        Err(error) => {
            return crate::PlatformError::Internal(format!(
                "Could not read the project's erasure requests: {error}"
            ))
            .into_response()
        }
    };
    let now = Utc::now();
    no_cache_json(json!({
        "requests": requests
            .iter()
            .filter_map(|request| progress_line(request, now))
            .collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn erasing(progress: Value) -> OpenRequest {
        OpenRequest {
            id: Uuid::nil(),
            status: IN_PROGRESS.to_string(),
            progress: Some(progress),
            attempts: None,
            failure_reason: None,
            updated_at: None,
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-19T08:00:00Z")
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_finding_time_reads_as_its_millisecond_as_node_reads_it() {
        assert_eq!(
            nanoseconds_to_iso("1766131200123456789").as_deref(),
            Some("2025-12-19T08:00:00.123Z")
        );
        assert_eq!(
            nanoseconds_to_iso("0").as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
        // Twenty digits are as far as a time goes: a date far off, as JavaScript writes it.
        assert_eq!(
            nanoseconds_to_iso("99999999999999999999").as_deref(),
            Some("5138-11-16T09:46:39.999Z")
        );
        assert_eq!(nanoseconds_to_iso("123456789012345678901"), None);
        assert_eq!(nanoseconds_to_iso("12a"), None);
        assert_eq!(nanoseconds_to_iso(""), None);
    }

    #[test]
    fn a_queued_request_has_no_stage_and_one_that_is_over_has_no_line() {
        let mut request = erasing(json!({}));
        request.status = PENDING.to_string();
        assert_eq!(
            progress_line(&request, now()),
            Some(
                json!({ "requestId": Uuid::nil().to_string(), "status": "Pending", "stage": null })
            )
        );
        request.status = "Completed".to_string();
        assert_eq!(progress_line(&request, now()), None);
    }

    #[test]
    fn a_failed_run_tries_again_ten_minutes_later_for_each_attempt() {
        let mut request = erasing(json!({ "toldAt": "2026-12-19T07:00:00.000Z" }));
        request.failure_reason = Some("  ClickHouse said no.  ".to_string());
        request.attempts = Some(3);
        request.updated_at = Some(now() - Duration::minutes(5));
        let line = progress_line(&request, now()).unwrap_or_default();
        assert_eq!(line["stage"], "retrying");
        assert_eq!(line["retryAt"], "2026-12-19T08:25:00.000Z");
        assert_eq!(line["failureReason"], "ClickHouse said no.");

        // A wait that has passed reads as now; no attempts counted is one.
        request.attempts = None;
        request.updated_at = Some(now() - Duration::hours(1));
        let line = progress_line(&request, now()).unwrap_or_default();
        assert_eq!(line["retryAt"], "2026-12-19T08:00:00.000Z");
    }

    #[test]
    fn each_step_of_an_erasing_request_reads_as_the_page_says_it() {
        let stage_of =
            |progress: Value| progress_line(&erasing(progress), now()).unwrap_or_default();
        assert_eq!(stage_of(json!(null))["stage"], "starting");
        assert_eq!(stage_of(json!("not progress"))["stage"], "starting");
        assert_eq!(
            stage_of(json!({ "toldAt": "2026-12-19T07:00:00.000Z" }))["stage"],
            "applying"
        );
        let reading = stage_of(json!({
            "toldAt": "2026-12-19T07:00:00.000Z",
            "findings": {
                "number": 2,
                "startedAt": "2026-12-19T07:10:00.000Z",
                "after": { "time": "1766131200123456789", "id": "finding-id" },
                "isFinal": false,
                "endedAt": null,
            },
        }));
        assert_eq!(
            reading,
            json!({
                "requestId": Uuid::nil().to_string(),
                "status": "InProgress",
                "stage": "reading-findings",
                "pass": 2,
                "readUpTo": "2025-12-19T08:00:00.123Z",
            })
        );
        // Never the finding's id.
        assert!(!reading.to_string().contains("finding-id"));
        let final_check = stage_of(json!({
            "findings": { "number": 0, "startedAt": "2026-12-19T07:10:00.000Z", "isFinal": true },
        }));
        assert_eq!(
            final_check,
            json!({
                "requestId": Uuid::nil().to_string(),
                "status": "InProgress",
                "stage": "final-check",
                "pass": 1,
            })
        );
        let waiting = stage_of(json!({
            "toldAt": "2026-12-19T07:00:00.000Z",
            "cleanSince": "2026-12-19T07:55:00.000Z",
            "findings": {
                "number": 1,
                "startedAt": "2026-12-19T07:10:00.000Z",
                "endedAt": "2026-12-19T07:20:00.000Z",
            },
        }));
        assert_eq!(waiting["stage"], "waiting-for-final-check");
        assert_eq!(waiting["finalCheckAt"], "2026-12-19T08:07:30.000Z");
        // A pass with no start reads as none.
        assert_eq!(
            stage_of(json!({ "findings": { "number": 3, "isFinal": true } }))["stage"],
            "starting"
        );
    }
}
