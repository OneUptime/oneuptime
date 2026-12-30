//! Security Case Context: Matches, Impact, and Story (`POST /api/security-case-context/{matches,impact,story}`).
//!
//! 1:1 port of Node's `Server/API/SecurityCaseContextAPI.ts`,
//! `Server/Utils/SecurityCase/Context/{SecurityCaseContextScope,SecurityCaseMatches,SecurityCaseImpact,SecurityCaseDataAtRisk,SecurityCaseStory}.ts`,
//! and `Utils/SecurityCase/{SecurityCaseMatchRules,SecurityCaseEdgeFacts,SecurityCaseImpactFacts,SecurityCaseStoryItems}.ts`.

pub mod data_at_risk;
pub mod impact;
pub mod matches;
pub mod routes;
pub mod story;

use crate::security_case_connections::match_rules::get_case_connection_window;
use crate::security_case_connections::{
    is_refused_analytics_error, is_refused_db_error, SecurityConnectionWindow,
};
use crate::security_data_hooks::common::table as pg_table;
use crate::security_signals::entities::{read_security_entities, SecurityEntity};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_schema_ir::PgTableDescriptor;
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// OCSF Detection/Compliance Finding class UIDs excluded from event lists (`SECURITY_FINDING_CLASS_UIDS`).
pub const SECURITY_FINDING_CLASS_UIDS: [i64; 2] = [2004, 2005];

/// OCSF HTTP Activity class UID (`HTTP_ACTIVITY_CLASS_UID`).
pub const HTTP_ACTIVITY_CLASS_UID: i64 = 4002;

/// ClickHouse read timeout for context queries, in seconds (`SECURITY_CONNECTION_READ_TIME_LIMIT`).
pub const CONTEXT_READ_TIMEOUT_SECS: u32 = 15;

/// The case itself, its entities, and its connection window (`SecurityCaseContextScope`).
#[derive(Debug, Clone)]
pub struct SecurityCaseContextScope {
    /// Raw case row read with caller's permissions.
    pub security_case: PgRow,
    /// Entities named by the case.
    pub entities: Vec<SecurityEntity>,
    /// Case connection window (`getCaseConnectionWindow`).
    pub window: SecurityConnectionWindow,
    /// Earliest detection time on the case, if any.
    pub first_detected_at: Option<DateTime<Utc>>,
}

/// Reads the case scope with caller's permissions (`readSecurityCaseContextScope`).
///
/// # Errors
///
/// Propagates `DbError` if reading `SecurityCase` fails or is refused.
pub async fn read_security_case_context_scope(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Option<SecurityCaseContextScope>, DbError> {
    let tbl = table("SecurityCase")?;
    let query = object([
        ("_id", json!(security_case_id.to_string())),
        ("projectId", json!(project_id.to_string())),
    ]);
    let sel = select(&[
        "_id",
        "projectId",
        "entities",
        "createdAt",
        "firstDetectedAt",
        "lastDetectedAt",
        "acknowledgedAt",
        "containedAt",
        "closedAt",
        "incidentId",
        "detectionCount",
    ]);
    let found = service
        .find_by(tbl, query, Some(&sel), None, 0, 1, props, false)
        .await?;
    let Some(security_case) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let first_detected_at = date_of(&security_case, "firstDetectedAt");
    let last_detected_at = date_of(&security_case, "lastDetectedAt");
    let created_at = date_of(&security_case, "createdAt");
    let entities = read_security_entities(security_case.get("entities"));
    let window = get_case_connection_window(first_detected_at, last_detected_at, created_at, now);

    Ok(Some(SecurityCaseContextScope {
        security_case,
        entities,
        window,
        first_detected_at,
    }))
}

/// Tracks unreadable, failed, and truncated sources across parallel context reads
/// (`SecurityCaseSourceTracker`).
#[derive(Debug, Default)]
pub struct SourceTracker<S: Copy + Ord + std::fmt::Debug> {
    label: &'static str,
    unreadable: BTreeSet<S>,
    failed: BTreeSet<S>,
    truncated: BTreeSet<S>,
}

impl<S: Copy + Ord + std::fmt::Debug> SourceTracker<S> {
    /// Creates a new tracker with the given log label.
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            unreadable: BTreeSet::new(),
            failed: BTreeSet::new(),
            truncated: BTreeSet::new(),
        }
    }

    /// Records the outcome of a database read, returning `Some(val)` on success.
    pub fn record_db<T>(&mut self, source: S, result: Result<T, DbError>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(error) => {
                if is_refused_db_error(&error) {
                    self.unreadable.insert(source);
                } else {
                    self.failed.insert(source);
                    tracing::error!(
                        label = self.label,
                        ?source,
                        %error,
                        "Context source could not be read"
                    );
                }
                None
            }
        }
    }

    /// Records the outcome of an analytics read, returning `Some(val)` on success.
    pub fn record_analytics<T>(
        &mut self,
        source: S,
        result: Result<T, AnalyticsApiError>,
    ) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(error) => {
                if is_refused_analytics_error(&error) {
                    self.unreadable.insert(source);
                } else {
                    self.failed.insert(source);
                    tracing::error!(
                        label = self.label,
                        ?source,
                        %error,
                        "Context analytics source could not be read"
                    );
                }
                None
            }
        }
    }

    /// Marks `source` as unreadable.
    pub fn mark_unreadable(&mut self, source: S) {
        self.unreadable.insert(source);
    }

    /// Marks `source` as failed.
    pub fn mark_failed(&mut self, source: S) {
        self.failed.insert(source);
    }

    /// Marks `source` as truncated.
    pub fn mark_truncated(&mut self, source: S) {
        self.truncated.insert(source);
    }

    /// Bounds `rows` to at most `max`, marking `source` truncated if there were more.
    pub fn bound<T>(&mut self, source: S, mut rows: Vec<T>, max: usize) -> Vec<T> {
        if rows.len() > max {
            self.truncated.insert(source);
            rows.truncate(max);
        }
        rows
    }

    /// Unreadable sources sorted lexicographically by wire string.
    pub fn unreadable_sorted(&self, as_str: fn(S) -> &'static str) -> Vec<S> {
        let mut out: Vec<S> = self.unreadable.iter().copied().collect();
        out.sort_by_key(|s| as_str(*s));
        out
    }

    /// Failed sources (excluding any already marked unreadable) sorted lexicographically by wire string.
    pub fn failed_sorted(&self, as_str: fn(S) -> &'static str) -> Vec<S> {
        let mut out: Vec<S> = self
            .failed
            .iter()
            .copied()
            .filter(|s| !self.unreadable.contains(s))
            .collect();
        out.sort_by_key(|s| as_str(*s));
        out
    }

    /// Truncated sources sorted lexicographically by wire string.
    pub fn truncated_sorted(&self, as_str: fn(S) -> &'static str) -> Vec<S> {
        let mut out: Vec<S> = self.truncated.iter().copied().collect();
        out.sort_by_key(|s| as_str(*s));
        out
    }
}

/// Request outcome rank matching Node's `getRequestOutcomeRank`:
/// unknown = 0, Rejected = 1, Reached App = 2, Errored = 3, Reached Database = 4.
pub fn get_request_outcome_rank(outcome: Option<&str>) -> i32 {
    match outcome.and_then(SecurityEventRequestOutcome::parse) {
        Some(SecurityEventRequestOutcome::Rejected) => 1,
        Some(SecurityEventRequestOutcome::ReachedApp) => 2,
        Some(SecurityEventRequestOutcome::Errored) => 3,
        Some(SecurityEventRequestOutcome::ReachedDatabase) => 4,
        None => 0,
    }
}

/// Formats a UTC timestamp in JS `Date.toISOString()` format (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Truncates text to at most `limit` UTF-16 code units, appending `…` if cut.
pub fn cut_text(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= limit {
        return trimmed.to_string();
    }
    if limit <= 1 {
        return "…".to_string();
    }
    let prefix = String::from_utf16_lossy(&units[..limit - 1]);
    format!("{prefix}…")
}

/// Returns the trimmed first line of `value`, bounded to `limit`.
pub fn first_line(value: &str, limit: usize) -> String {
    let trimmed = value.trim();
    let line = trimmed.split('\n').next().unwrap_or(trimmed);
    cut_text(line, limit)
}

/// Looks up a Postgres table in the schema IR.
pub fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    pg_table(name)
}

/// Builds a JSON object map from key-value pairs.
pub fn object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (k, v) in entries {
        map.insert(k.to_string(), v);
    }
    map
}

/// Builds a `PgService` select map (`{ col: true, ... }`).
pub fn select(cols: &[&str]) -> Map<String, Value> {
    let mut map = Map::new();
    for col in cols {
        map.insert((*col).to_string(), Value::Bool(true));
    }
    map
}

/// Reads a string or wrapped `{ value: "..." }` field from a `PgRow`.
pub fn col_str(row: &PgRow, key: &str) -> String {
    text_of_val(row.get(key)).unwrap_or_default()
}

/// Reads an ID string from a `PgRow` (supports raw string, `{ _id }`, `{ id }`, `{ value }`).
pub fn id_of(row: &PgRow, key: &str) -> Option<String> {
    id_of_val(row.get(key))
}

/// Reads an ID string from an arbitrary JSON value.
pub fn id_of_val(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Object(obj) => obj
            .get("_id")
            .or_else(|| obj.get("id"))
            .or_else(|| obj.get("value"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

/// Reads plain text from a JSON value (supporting `{ value: "..." }` wrappers).
pub fn text_of_val(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Reads a UTC timestamp from a `PgRow`.
pub fn date_of(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    date_of_val(row.get(key))
}

/// Reads a UTC timestamp from a JSON value (string or `{ value: "..." }`).
pub fn date_of_val(val: Option<&Value>) -> Option<DateTime<Utc>> {
    let s = text_of_val(val)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .map(|d| d.with_timezone(&Utc))
        .ok()
        .or_else(|| ou_db_ch::parse_datetime_str(trimmed).ok())
}

/// Reads an integer count from a JSON value (number or numeric string).
pub fn int_of_val(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.trunc() as i64)
        }),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Reads a `bool` from a `PgRow`.
pub fn bool_of(row: &PgRow, key: &str) -> Option<bool> {
    row.get(key).and_then(Value::as_bool)
}
