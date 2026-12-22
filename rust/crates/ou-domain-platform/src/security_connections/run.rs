//! One operation on a connection and what came of it
//! (`Types/SecurityEvent/Connectors/SecurityEventConnectionDiagnostics.ts`): what a
//! `SecurityEventConnectionRun` keeps and the Dashboard's Diagnostics shows.

use chrono::{DateTime, Duration, Utc};
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::{iso, ConnectorCheck, ConnectorSample};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// The attribute an imported event names its connection by, so View events opens what one
/// connection brought in (`SECURITY_CONNECTION_ID_ATTRIBUTE`).
pub const CONNECTION_ID_ATTRIBUTE: &str = "oneuptime.security_connection.id";
/// The attribute it names the connection's product by.
pub const CONNECTION_PROVIDER_ATTRIBUTE: &str = "oneuptime.security_connection.provider";

/// The statuses of a run still in flight (`SECURITY_EVENT_CONNECTION_RUN_ACTIVE_STATUSES`).
pub const ACTIVE_STATUSES: [&str; 2] = ["queued", "running"];

/// The longest range a person may preview or import.
pub const MAX_RANGE_DAYS: i64 = 7;

/// What a run does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunType {
    /// Checks that the product can be read.
    Test,
    /// Reads and stores what is new.
    Poll,
    /// Reads a range and stores nothing.
    Preview,
    /// Reads a range and stores it.
    Backfill,
}

impl RunType {
    /// As a run's row keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Poll => "poll",
            Self::Preview => "preview",
            Self::Backfill => "backfill",
        }
    }
}

/// How a run ended, or where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// Waiting for a worker.
    Queued,
    /// On one.
    Running,
    /// Read to the end, with records.
    Success,
    /// Read to the end, with none.
    Empty,
    /// Not read to the end.
    Partial,
    /// Not done.
    Failed,
}

impl RunStatus {
    /// As a run's row keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Success => "success",
            Self::Empty => "empty",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

/// What to run (`SecurityEventConnectionRunOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOptions {
    /// The operation.
    pub run_type: RunType,
    /// Its run's row, when it has one.
    pub run_id: Option<Uuid>,
    /// The range a preview or a backfill reads.
    pub range: Option<(DateTime<Utc>, DateTime<Utc>)>,
}

/// Whether `text` is a moment with its time zone, as an API client has to write one.
fn is_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let at = |index: usize, byte: u8| bytes.get(index) == Some(&byte);
    let starts = digits(0..4)
        && at(4, b'-')
        && digits(5..7)
        && at(7, b'-')
        && digits(8..10)
        && at(10, b'T')
        && digits(11..13)
        && at(13, b':')
        && digits(14..16);
    let zone = text
        .len()
        .checked_sub(6)
        .and_then(|start| text.get(start..));
    let has_offset = zone.is_some_and(|zone| {
        let zone = zone.as_bytes();
        matches!(zone[0], b'+' | b'-')
            && zone[1..3].iter().all(u8::is_ascii_digit)
            && zone[3] == b':'
            && zone[4..].iter().all(u8::is_ascii_digit)
    });
    starts && (text.ends_with('Z') || has_offset)
}

impl RunOptions {
    /// A poll, with no row of its own.
    pub const POLL: Self = Self {
        run_type: RunType::Poll,
        run_id: None,
        range: None,
    };

    /// What a request, or a run's row, asks for (`validateOptions`).
    ///
    /// # Errors
    ///
    /// What is wrong with it, for the person who asked.
    pub fn read(value: &Value, now: DateTime<Utc>) -> Result<Self, String> {
        let Some(asked) = value.as_object() else {
            return Err("A connection operation is required.".to_string());
        };
        let run_type = match asked.get("type").and_then(Value::as_str) {
            Some("test") => RunType::Test,
            Some("poll") => RunType::Poll,
            Some("preview") => RunType::Preview,
            Some("backfill") => RunType::Backfill,
            _ => return Err("Choose test, poll, preview, or backfill.".to_string()),
        };
        let (start, end) = (asked.get("startTime"), asked.get("endTime"));
        if matches!(run_type, RunType::Test | RunType::Poll) {
            if start.is_some() || end.is_some() {
                return Err("Use preview or backfill to select a historical period.".to_string());
            }
            return Ok(Self {
                run_type,
                run_id: None,
                range: None,
            });
        }
        let moment = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .filter(|text| is_timestamp(text))
                .and_then(js_date_parse)
        };
        let (Some(start), Some(end)) = (moment(start), moment(end)) else {
            return Err(
                "Valid startTime and endTime timestamps with timezones are required.".to_string(),
            );
        };
        if start >= end || end - start > Duration::days(MAX_RANGE_DAYS) || end > now {
            return Err(
                "Choose a past time range of up to seven days, with start before end.".to_string(),
            );
        }
        Ok(Self {
            run_type,
            run_id: None,
            range: Some((start, end)),
        })
    }

    /// The request a run's row keeps, saying whether the schedule made it.
    pub fn to_request(self, scheduled: bool) -> Value {
        let mut request = Map::new();
        request.insert("type".into(), self.run_type.as_str().into());
        if let Some((start, end)) = self.range {
            request.insert("startTime".into(), iso(start).into());
            request.insert("endTime".into(), iso(end).into());
        }
        request.insert("scheduled".into(), scheduled.into());
        Value::Object(request)
    }
}

/// A poll's late sweep: the stretch before its window it read again, and what that found
/// (`SecurityEventConnectionLateSweepResult`). The run's own counts include these.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LateSweepResult {
    /// Where it starts.
    pub window_start: String,
    /// Where it ends: where the poll's window starts.
    pub window_end: String,
    /// Records read.
    pub fetched_count: u64,
    /// Records stored.
    pub ingested_count: u64,
    /// Records stored before.
    pub duplicate_count: u64,
    /// Requests sent.
    pub request_count: u64,
    /// Whether all of it was read.
    pub complete: bool,
    /// Why not, when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What came of a run (`SecurityEventConnectionRunResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    /// What it did.
    #[serde(rename = "type")]
    pub run_type: RunType,
    /// The product.
    pub provider: String,
    /// Its row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// How it ended.
    pub status: RunStatus,
    /// When it started.
    pub started_at: String,
    /// When it ended.
    pub completed_at: String,
    /// How long it took.
    pub duration_ms: u64,
    /// The start of the stretch of creation time it read.
    pub window_start: String,
    /// Its end.
    pub window_end: String,
    /// Records the product returned.
    pub fetched_count: u64,
    /// Events stored.
    pub ingested_count: u64,
    /// Records stored before.
    pub duplicate_count: u64,
    /// Records of no kind the product is read for.
    pub rejected_count: u64,
    /// Records that could not be made into an event.
    pub failed_count: u64,
    /// Whether the window was read to its end.
    pub complete: bool,
    /// Requests sent.
    pub request_count: u64,
    /// What there is to know of it.
    pub warnings: Vec<String>,
    /// Some of the records.
    pub samples: Vec<ConnectorSample>,
    /// Each step of it.
    pub checks: Vec<ConnectorCheck>,
    /// The earliest stored event's time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_time_start: Option<String>,
    /// The latest's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_time_end: Option<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The minutes of creation time this poll read past its cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_minutes: Option<i64>,
    /// The minutes the next poll may read past its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_chunk_minutes: Option<i64>,
    /// Whether one minute still held more than a poll can read, and was moved past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced_advance: Option<bool>,
    /// The time no scheduled window may start before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_floor: Option<String>,
    /// The poll's late sweep, when it made one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late_sweep: Option<LateSweepResult>,
    /// What the product's connector had to say of the read. Never a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_details: Option<Map<String, Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        js_date_parse("2026-10-05T12:00:00Z").unwrap_or_default()
    }

    #[test]
    fn what_a_person_asks_for_is_one_of_four_operations_and_a_past_week_at_most() {
        let range = |start: &str, end: &str| {
            RunOptions::read(
                &json!({ "type": "preview", "startTime": start, "endTime": end }),
                now(),
            )
        };
        let read = range("2026-10-04T10:00:00+02:00", "2026-10-05T11:00:00.250Z");
        assert_eq!(
            read.map(|options| options.to_request(false)),
            Ok(json!({
                "type": "preview", "startTime": "2026-10-04T08:00:00.000Z",
                "endTime": "2026-10-05T11:00:00.250Z", "scheduled": false
            }))
        );
        let no_zone = "Valid startTime and endTime timestamps with timezones are required.";
        let no_range = "Choose a past time range of up to seven days, with start before end.";
        for (start, end, refusal) in [
            ("2026-10-04T10:00:00", "2026-10-05T11:00:00Z", no_zone),
            ("2026-10-04", "2026-10-05T11:00:00Z", no_zone),
            ("2026-13-04T10:00:00Z", "2026-10-05T11:00:00Z", no_zone),
            ("2026-10-05T11:00:00Z", "2026-10-04T10:00:00Z", no_range),
            ("2026-10-05T11:00:00Z", "2026-10-05T11:00:00Z", no_range),
            ("2026-09-20T11:00:00Z", "2026-10-05T11:00:00Z", no_range),
            ("2026-10-05T11:00:00Z", "2026-10-05T12:00:01Z", no_range),
        ] {
            assert_eq!(range(start, end), Err(refusal.to_string()), "{start} {end}");
        }
        for (asked, refusal) in [
            (json!(null), "A connection operation is required."),
            (json!([]), "A connection operation is required."),
            (
                json!({ "type": "sweep" }),
                "Choose test, poll, preview, or backfill.",
            ),
            (
                json!({ "type": "poll", "startTime": "2026-10-05T11:00:00Z" }),
                "Use preview or backfill to select a historical period.",
            ),
        ] {
            assert_eq!(RunOptions::read(&asked, now()), Err(refusal.to_string()));
        }
        // What a scheduled poll's row keeps reads back as a poll.
        let kept = RunOptions::POLL.to_request(true);
        assert_eq!(kept, json!({ "type": "poll", "scheduled": true }));
        assert_eq!(RunOptions::read(&kept, now()), Ok(RunOptions::POLL));
    }
}
