//! How active some values - a host, a user, an address - have been in a project's security events
//! over a window (`SecurityEventService.findObservableActivity`, `9d77202ce4e`): what the case
//! page's entity panel shows, and what OneUptime AI answers `security_entity_activity` with.

use chrono::{DateTime, NaiveDateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ClickHouseError, ParamOptions,
    QuerySettings, Statement,
};
use serde_json::Value;

use crate::scope::TelemetryServiceFilter;

/// The most values one lookup reads (`OBSERVABLE_ACTIVITY_MAX_VALUES`).
pub const OBSERVABLE_ACTIVITY_MAX_VALUES: usize = 50;

/// How long the read may take, a person waiting (`maxExecutionTimeInSeconds`).
const ACTIVITY_READ_SECONDS: u32 = 30;

/// How the events of a window named one value (`ObservableActivity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservableActivity {
    /// The value, as the events store it.
    pub value: String,
    /// How many events named it.
    pub event_count: i64,
    /// How many of them were findings.
    pub finding_count: i64,
    /// The worst severity among them, by OCSF's number.
    pub max_severity_id: i64,
    /// When the first of them was.
    pub first_seen: Option<DateTime<Utc>>,
    /// When the last of them was.
    pub last_seen: Option<DateTime<Utc>>,
}

/// A whole number of a row ClickHouse returned: a 64-bit one is written as text.
fn number_of(row: &Value, key: &str) -> i64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// A time ClickHouse returned ("2026-10-14 09:00:00.000000000", in UTC); none for none.
fn time_of(row: &Value, key: &str) -> Option<DateTime<Utc>> {
    let text = row.get(key)?.as_str()?;
    NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|at| at.and_utc())
}

/// How the project's security events of the sources `services` lets the caller read named each
/// of `values` over the window from `start` to `end`, the busiest first, at most fifty: one that
/// no event named is left out. Values are matched as stored.
pub async fn observable_activity(
    clickhouse: &ClickHouseClient,
    project_id: &str,
    values: &[String],
    (start, end): (DateTime<Utc>, DateTime<Utc>),
    services: &TelemetryServiceFilter,
) -> Result<Vec<ObservableActivity>, ClickHouseError> {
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
    // A case's people and addresses: no record ClickHouse keeps of the query may hold them.
    statement.push_sql(" AND hasAny(observables, ");
    statement.push_text_array_param(&wanted, ParamOptions::read_by_index());
    statement.push_sql(") AND has(");
    statement.push_text_array_param(&wanted, ParamOptions::keep_out_of_plan());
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
        .await?;
    Ok(rows
        .iter()
        .map(|row| ObservableActivity {
            value: row
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            event_count: number_of(row, "eventCount"),
            finding_count: number_of(row, "findingCount"),
            max_severity_id: number_of(row, "maxSeverityId"),
            first_seen: time_of(row, "firstSeen"),
            last_seen: time_of(row, "lastSeen"),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
            time_of(&row, "firstSeen").map(|at| at.to_rfc3339()),
            Some("2026-10-14T09:00:00+00:00".to_owned())
        );
        assert_eq!(time_of(&row, "lastSeen"), None);
    }
}
