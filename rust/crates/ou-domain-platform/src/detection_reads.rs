//! What a judgement of a detection rule reads (`DetectionArrivalRead.ts`,
//! `SecurityWatchlistMatch.ts`'s limits): which events it is for, what had come in by then and
//! before, the settings every such read runs with, and the group of events a read answers.

use crate::detection_rule_evaluator::DETECTION_LATE_EVENT_WINDOW_IN_MINUTES;
use crate::security_kept_matches::Failure;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_str, to_array_text,
    ChParamType, ClickHouseClient, ParamOptions, QuerySettings, SettingValue, Statement,
};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The most bytes of values one read may send, as its address carries them.
const MAX_READ_PARAMETER_BYTES: usize = 900 * 1024;
/// The most values one read may send.
const MAX_READ_PARAMETERS: usize = 900;

/// The events a judgement is for, and what had come in by then (`DetectionArrivalRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionArrival {
    /// Which events.
    pub events: ArrivedEvents,
    /// The earliest time any of them happened.
    pub candidate_start: DateTime<Utc>,
    /// The latest, exclusive.
    pub candidate_end: DateTime<Utc>,
}

/// Which events a judgement is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrivedEvents {
    /// Those that arrived in a scheduled run's stretch.
    Run {
        /// Exclusive.
        after: DateTime<Utc>,
        /// Inclusive.
        until: DateTime<Utc>,
    },
    /// Those of one write, by their ids.
    Write {
        /// The ids of its events.
        ids: Vec<String>,
        /// The first of them.
        first_id: String,
        /// The last.
        last_id: String,
    },
}

/// Binds a moment as `createdAt` keeps one: to the second.
pub fn push_second(stmt: &mut Statement, at: DateTime<Utc>) {
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(at));
}

impl DetectionArrival {
    /// What had come in when the last of the events did (`detectionArrivedBy`).
    pub fn arrived_by(&self) -> Statement {
        let mut stmt = Statement::new();
        match &self.events {
            ArrivedEvents::Run { until, .. } => {
                stmt.push_sql("createdAt <= ");
                push_second(&mut stmt, *until);
            }
            ArrivedEvents::Write { last_id, .. } => {
                stmt.push_sql("_id <= ");
                stmt.push_text_param(last_id, ParamOptions::plain());
            }
        }
        stmt
    }

    /// What had come in before any of them did (`detectionArrivedBefore`).
    pub fn arrived_before(&self) -> Statement {
        let mut stmt = Statement::new();
        match &self.events {
            ArrivedEvents::Run { after, .. } => {
                stmt.push_sql("createdAt <= ");
                push_second(&mut stmt, *after);
            }
            ArrivedEvents::Write { first_id, .. } => {
                stmt.push_sql("_id < ");
                stmt.push_text_param(first_id, ParamOptions::plain());
            }
        }
        stmt
    }

    /// Whether an event is one of them (`isDetectionArrivalCandidate`): for a run, one that
    /// arrived in its stretch, no more than a day after it happened.
    pub fn is_candidate(&self) -> Statement {
        let mut stmt = Statement::new();
        match &self.events {
            ArrivedEvents::Run { after, until } => {
                stmt.push_sql("(createdAt > ");
                push_second(&mut stmt, *after);
                stmt.push_sql(" AND createdAt <= ");
                push_second(&mut stmt, *until);
                stmt.push_sql(" AND time >= createdAt - toIntervalSecond(");
                stmt.push_param(
                    ChParamType::Int64,
                    (DETECTION_LATE_EVENT_WINDOW_IN_MINUTES * 60).to_string(),
                );
                stmt.push_sql("))");
            }
            ArrivedEvents::Write { ids, .. } => {
                stmt.push_sql("has(");
                stmt.push_text_array_param(ids, ParamOptions::plain());
                stmt.push_sql(", _id)");
            }
        }
        stmt
    }
}

/// One group a rule's read matched (`DetectionMatchGroup`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectionMatchGroup {
    /// The group's value; empty for a rule that groups by nothing.
    pub group_value: String,
    /// Its events.
    pub match_count: i64,
    /// How many different values it showed, for a rule that counts them.
    pub distinct_count: i64,
    /// One event's message.
    pub sample_message: String,
    /// What some of its events name.
    pub sample_observables: Vec<String>,
    /// When its first event happened, when the read asked.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// The fields a correlation grouped by, with the group's value of each; `None` for a rule
    /// that is no correlation.
    pub group_fields: Option<Vec<(String, String)>>,
    /// What happened, in a correlation's words.
    pub summary: Option<String>,
}

impl DetectionMatchGroup {
    /// What the group's finding names first: each value it is grouped by.
    pub fn group_observables(&self) -> Vec<String> {
        match &self.group_fields {
            Some(fields) => fields.iter().map(|(_, value)| value.clone()).collect(),
            None if self.group_value.is_empty() => Vec::new(),
            None => vec![self.group_value.clone()],
        }
    }
}

/// What a detection read runs with: on a cluster, a set of groups read from the events is sent
/// to every shard (`DETECTION_GROUP_SET_SETTINGS`).
pub fn detection_read_settings() -> QuerySettings {
    QuerySettings::background().with_additional(
        "distributed_product_mode",
        SettingValue::Str("global".to_string()),
    )
}

/// How many bytes a value takes in the address of a read (`getParameterTextUrlBytes`).
fn url_bytes(text: &str) -> usize {
    text.bytes()
        .map(|byte| match byte {
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'*' | b'-' | b'.' | b'_' | b' ' => 1,
            b'\t' | b'\n' | b'\r' => 4,
            b'\'' | b'\\' => 6,
            _ => 3,
        })
        .sum()
}

fn kilobytes(bytes: usize) -> String {
    format!("{} KB", bytes.div_ceil(1024))
}

/// Refuses a read that sends more values than ClickHouse takes (`assertDetectionReadFits`).
///
/// # Errors
///
/// Saying how many it would send, and what to do instead.
pub fn check_read_fits(stmt: &Statement) -> Result<(), String> {
    if stmt.params.len() > MAX_READ_PARAMETERS {
        return Err(format!(
            "This rule compares more values than one read can send to the database: about {}, where {MAX_READ_PARAMETERS} fit. Put a long list of values in a watchlist and match it with |expand: a read sends a watchlist's values together.",
            crate::detection_rule_evaluator::format_count(stmt.params.len())
        ));
    }
    let bytes: usize = stmt
        .params
        .iter()
        .map(|(name, value)| "param_=&".len() + name.len() + url_bytes(value))
        .sum();
    if bytes > MAX_READ_PARAMETER_BYTES {
        return Err(format!(
            "This rule reads more watchlist values than one read can send to the database: about {}, where {} fit. Read fewer or shorter watchlists, or follow a threat intel feed for a long list.",
            kilobytes(bytes),
            kilobytes(MAX_READ_PARAMETER_BYTES)
        ));
    }
    Ok(())
}

/// The rows of a detection read that fits.
///
/// # Errors
///
/// When it does not, or ClickHouse refuses it: `what` could not be read.
pub async fn read_rows(
    clickhouse: &ClickHouseClient,
    stmt: &Statement,
    what: &str,
) -> Result<Vec<Value>, Failure> {
    check_read_fits(stmt).map_err(Failure::of_what_is_wrong)?;
    clickhouse
        .query_statement_json_values(stmt, &detection_read_settings())
        .await
        .map_err(|error| Failure::of_read(&format!("{what} could not be read"), &error))
}

/// Which of the Detection Findings `uids` of the project are written already, `since` then.
pub(crate) async fn read_written_findings(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    uids: &[String],
    since: DateTime<Utc>,
) -> Result<BTreeSet<String>, Failure> {
    if uids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut stmt = Statement::from_sql("SELECT eventUid FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND has(");
    stmt.push_param(ChParamType::ArrayString, to_array_text(uids));
    stmt.push_sql(", eventUid) AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    stmt.push_sql(" LIMIT ");
    stmt.push_param(ChParamType::Int64, uids.len().to_string());
    let rows = read_rows(clickhouse, &stmt, "The findings already written").await?;
    Ok(rows
        .iter()
        .filter_map(|row| row.get("eventUid").and_then(Value::as_str))
        .filter(|uid| !uid.is_empty())
        .map(str::to_string)
        .collect())
}

/// A whole number of a row, which ClickHouse writes as text when it is large.
pub fn read_number(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.trunc() as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

/// A moment of a row.
pub fn read_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    parse_datetime_str(value?.as_str()?).ok()
}

/// Text of a row; a number as it is written.
pub fn read_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// A list of texts of a row.
pub fn read_texts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().map(|item| read_text(Some(item))).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_that_sends_too_many_values_says_what_to_do() {
        let mut stmt = Statement::new();
        for _ in 0..MAX_READ_PARAMETERS {
            stmt.push_param(ChParamType::String, "x");
        }
        assert_eq!(check_read_fits(&stmt), Ok(()));
        stmt.push_param(ChParamType::String, "x");
        assert!(check_read_fits(&stmt)
            .err()
            .unwrap_or_default()
            .contains("about 901, where 900 fit"));

        let mut long = Statement::new();
        long.push_param(ChParamType::String, "\\".repeat(160 * 1024));
        assert!(check_read_fits(&long)
            .err()
            .unwrap_or_default()
            .contains("about 961 KB, where 900 KB fit"));
    }
}
