//! Persistent progress kept on `SecurityUserErasureRequest.progress`
//! (`SecurityUserErasureProgress.ts`, #11160, #12246, #12590, #12609).
//!
//! Serializes to the exact camelCase JSONB schema read by
//! [`crate::security_user_erasure_progress`].

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Cursor into ClickHouse Detection Findings, ordered by `(time, _id)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingsCursor {
    /// Nanoseconds since epoch, as decimal string.
    pub time: String,
    /// Finding `_id`.
    pub id: String,
}

/// One read of the project's Detection Findings, from first to last (`SecurityUserErasureFindingsPass`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUserErasureFindingsPass {
    /// 1 for the first pass; incremented on each new pass.
    pub number: u64,
    /// ISO 8601 start timestamp.
    pub started_at: String,
    /// Last committed finding cursor.
    pub after: Option<FindingsCursor>,
    /// Findings changed in this pass.
    pub changed: u64,
    /// Findings un-named in this pass.
    pub unnamed: u64,
    /// Whether this pass started after `clean_since + DETECTION_TURN_SETTLE_MS`.
    pub is_final: bool,
    /// ISO 8601 end timestamp, or `None` while still reading.
    pub ended_at: Option<String>,
}

/// An in-flight check of vault + events (`SecurityUserErasureCheckPass`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUserErasureCheckPass {
    /// ISO 8601 start timestamp.
    pub started_at: String,
    /// ISO 8601 timestamp up to which events have been checked clean.
    pub read_from: Option<String>,
}

/// Steps of a resumable tell (`SecurityUserErasureTellStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityUserErasureTellStep {
    /// Collect named users from vault and events.
    Names,
    /// Rewrite Postgres records and discover correlation values.
    Records,
    /// Rewrite threat-intel stamps and count named events in ClickHouse.
    Events,
}

/// An in-flight tell pass (`SecurityUserErasureTellPass`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUserErasureTellPass {
    /// ISO 8601 start timestamp.
    pub started_at: String,
    /// Current tell step.
    pub step: SecurityUserErasureTellStep,
    /// ISO 8601 stretch cursor for the current step.
    pub read_from: Option<String>,
    /// Named events counted so far in the `Events` step.
    pub named_events: u64,
    /// Threat-intel stamps rewritten so far in the `Events` step.
    pub stamps: u64,
}

/// Stored progress JSONB (`SecurityUserErasureProgress`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUserErasureProgress {
    /// When ClickHouse was last told to unname events and erase vault rows.
    pub told_at: Option<String>,
    /// When a run last completed a check of vault + events.
    pub checked_at: Option<String>,
    /// Resumable check state.
    pub check: Option<SecurityUserErasureCheckPass>,
    /// Resumable tell state.
    pub tell: Option<SecurityUserErasureTellPass>,
    /// Maximum named events counted by a tell.
    pub named_events: u64,
    /// When vault + events were first confirmed clean.
    pub clean_since: Option<String>,
    /// Maximum findings un-named by a pass.
    pub unnamed_findings: u64,
    /// Active or most recent findings pass.
    pub findings: Option<SecurityUserErasureFindingsPass>,
}

/// Formats a UTC timestamp identically to JS `Date.prototype.toISOString()`.
pub fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parses an ISO 8601 string to Unix millis, returning `0` on invalid/absent values (matching Node's `timeOf`).
pub fn parse_time_ms(value: Option<&str>) -> i64 {
    let Some(text) = value.filter(|s| !s.is_empty()) else {
        return 0;
    };
    DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn read_time(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str().filter(|s| !s.is_empty())?;
    DateTime::parse_from_rfc3339(text).ok()?;
    Some(text.to_string())
}

fn read_count(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && *f > 0.0)
                    .map(|f| f.trunc() as u64)
            })
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn read_cursor(value: Option<&Value>) -> Option<FindingsCursor> {
    let obj = value?.as_object()?;
    let time = obj.get("time")?.as_str()?;
    let id = obj.get("id")?.as_str()?;
    if time.is_empty()
        || time.len() > 20
        || !time.bytes().all(|b| b.is_ascii_digit())
        || id.is_empty()
    {
        return None;
    }
    Some(FindingsCursor {
        time: time.to_string(),
        id: id.to_string(),
    })
}

fn read_check_pass(value: Option<&Value>) -> Option<SecurityUserErasureCheckPass> {
    let obj = value?.as_object()?;
    let started_at = read_time(obj.get("startedAt"))?;
    Some(SecurityUserErasureCheckPass {
        started_at,
        read_from: read_time(obj.get("readFrom")),
    })
}

fn read_tell_pass(value: Option<&Value>) -> Option<SecurityUserErasureTellPass> {
    let obj = value?.as_object()?;
    let started_at = read_time(obj.get("startedAt"))?;
    let step = match obj.get("step")?.as_str()? {
        "Names" => SecurityUserErasureTellStep::Names,
        "Records" => SecurityUserErasureTellStep::Records,
        "Events" => SecurityUserErasureTellStep::Events,
        _ => return None,
    };
    Some(SecurityUserErasureTellPass {
        started_at,
        step,
        read_from: read_time(obj.get("readFrom")),
        named_events: read_count(obj.get("namedEvents")),
        stamps: read_count(obj.get("stamps")),
    })
}

fn read_findings_pass(value: Option<&Value>) -> Option<SecurityUserErasureFindingsPass> {
    let obj = value?.as_object()?;
    let started_at = read_time(obj.get("startedAt"))?;
    Some(SecurityUserErasureFindingsPass {
        number: read_count(obj.get("number")).max(1),
        started_at,
        after: read_cursor(obj.get("after")),
        changed: read_count(obj.get("changed")),
        unnamed: read_count(obj.get("unnamed")),
        is_final: obj.get("isFinal") == Some(&Value::Bool(true)),
        ended_at: read_time(obj.get("endedAt")),
    })
}

/// Defensively reads `SecurityUserErasureRequest.progress` (`readErasureProgress`).
pub fn read_erasure_progress(value: Option<&Value>) -> SecurityUserErasureProgress {
    let Some(obj) = value.and_then(Value::as_object) else {
        return SecurityUserErasureProgress::default();
    };
    SecurityUserErasureProgress {
        told_at: read_time(obj.get("toldAt")),
        checked_at: read_time(obj.get("checkedAt")),
        check: read_check_pass(obj.get("check")),
        tell: read_tell_pass(obj.get("tell")),
        named_events: read_count(obj.get("namedEvents")),
        clean_since: read_time(obj.get("cleanSince")),
        unnamed_findings: read_count(obj.get("unnamedFindings")),
        findings: read_findings_pass(obj.get("findings")),
    }
}

/// Serializes `progress` into JSONB for storage.
pub fn to_stored_erasure_progress(progress: &SecurityUserErasureProgress) -> Value {
    serde_json::to_value(progress).unwrap_or_else(|_| Value::Object(serde_json::Map::new()))
}

/// Total events unnamed so far (`getEventsUnnamed`): max tell count + max findings pass count.
pub fn get_events_unnamed(progress: &SecurityUserErasureProgress) -> u64 {
    let current_findings = progress.findings.as_ref().map_or(0, |f| f.unnamed);
    progress
        .named_events
        .saturating_add(progress.unnamed_findings.max(current_findings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_erasure_progress_parses_all_nested_passes_and_rejects_malformed_fields() {
        assert_eq!(
            read_erasure_progress(None),
            SecurityUserErasureProgress::default()
        );
        assert_eq!(
            read_erasure_progress(Some(&json!("not-an-object"))),
            SecurityUserErasureProgress::default()
        );
        assert_eq!(parse_time_ms(None), 0);
        assert_eq!(parse_time_ms(Some("")), 0);
        assert_eq!(parse_time_ms(Some("not-a-time")), 0);
        assert!(parse_time_ms(Some("2026-04-10T10:00:00.000Z")) > 0);

        // Full progress round-trip with string & float counts, check, tell (Names/Records/Events), findings + cursor
        for (step_name, expected_step) in [
            ("Names", SecurityUserErasureTellStep::Names),
            ("Records", SecurityUserErasureTellStep::Records),
            ("Events", SecurityUserErasureTellStep::Events),
        ] {
            let raw = json!({
                "toldAt": "2026-04-10T10:00:00.000Z",
                "checkedAt": "invalid-date",
                "check": {
                    "startedAt": "2026-04-10T10:01:00.000Z",
                    "readFrom": "2026-04-10T09:00:00.000Z"
                },
                "tell": {
                    "startedAt": "2026-04-10T10:02:00.000Z",
                    "step": step_name,
                    "readFrom": "2026-04-10T08:00:00.000Z",
                    "namedEvents": "12",
                    "stamps": 3.7
                },
                "namedEvents": 5,
                "cleanSince": "2026-04-10T10:05:00.000Z",
                "unnamedFindings": "4",
                "findings": {
                    "number": 0,
                    "startedAt": "2026-04-10T10:06:00.000Z",
                    "after": { "time": "1700000000000000000", "id": "f-1" },
                    "changed": 2,
                    "unnamed": 9,
                    "isFinal": true,
                    "endedAt": "2026-04-10T10:07:00.000Z"
                }
            });
            let parsed = read_erasure_progress(Some(&raw));
            assert_eq!(parsed.checked_at, None);
            assert!(parsed.check.is_some());
            assert_eq!(parsed.tell.as_ref().map(|t| t.step), Some(expected_step));
            assert_eq!(parsed.tell.as_ref().map(|t| t.named_events), Some(12));
            assert_eq!(parsed.tell.as_ref().map(|t| t.stamps), Some(3));
            assert_eq!(parsed.findings.as_ref().map(|f| f.number), Some(1));
            assert_eq!(
                parsed.findings.as_ref().and_then(|f| f.after.as_ref()),
                Some(&FindingsCursor {
                    time: "1700000000000000000".to_string(),
                    id: "f-1".to_string(),
                })
            );
            assert_eq!(get_events_unnamed(&parsed), 14);
            let stored = to_stored_erasure_progress(&parsed);
            assert_eq!(read_erasure_progress(Some(&stored)), parsed);
        }

        // Unknown tell step & invalid cursor rejected cleanly
        let bad = json!({
            "tell": { "startedAt": "2026-04-10T10:00:00Z", "step": "Bogus" },
            "findings": {
                "startedAt": "2026-04-10T10:00:00Z",
                "after": { "time": "abc", "id": "f-1" }
            },
            "namedEvents": -5
        });
        let p = read_erasure_progress(Some(&bad));
        assert!(p.tell.is_none());
        assert!(p.findings.as_ref().and_then(|f| f.after.as_ref()).is_none());
        assert_eq!(p.named_events, 0);
    }
}
