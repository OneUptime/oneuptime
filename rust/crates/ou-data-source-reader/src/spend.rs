//! Shared warehouse job spend types and row parsers for the server and custom probes
//! (`DataWarehouseSpend.ts`, `readSpendRow` in `TableHealthCollector.ts`).

use ou_database_agent::js::{js_trim, utf16_prefix};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The most jobs one collection keeps, the costliest first (`MAX_SPEND_JOBS`).
pub const MAX_SPEND_JOBS: usize = 500;
/// The most tables one job is said to write (`MAX_WRITTEN_TABLES_PER_JOB`).
pub const MAX_WRITTEN_TABLES_PER_JOB: usize = 20;
/// The window spend is read over, in hours (`SPEND_WINDOW_IN_HOURS`).
pub const SPEND_WINDOW_IN_HOURS: i64 = 24;

const MAX_NAME_LENGTH: usize = 240;
const MAX_JOB_KEY_LENGTH: usize = 200;
const MAX_SEEN_BY_LENGTH: usize = 100;

/// A table a warehouse job wrote (`WrittenTableRef`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrittenTableRef {
    /// Its schema or dataset.
    pub schema: String,
    /// Its name.
    pub table: String,
}

/// One warehouse job's spend over the last day (`CollectedJobSpend`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedJobSpend {
    /// The warehouse's own key for the query, its values left out.
    pub job_key: String,
    /// Human-readable job name (never raw SQL).
    pub name: String,
    /// Warehouse user or service account.
    pub user: Option<String>,
    /// Warehouse or reservation name.
    pub warehouse: Option<String>,
    /// Owning team parsed from labels or query tags.
    pub team: Option<String>,
    /// Total runs in the spend window.
    pub runs: u64,
    /// Failed runs in the spend window.
    pub failed_runs: u64,
    /// Snowflake's compute credits; `None` where the warehouse bills otherwise.
    pub credits: Option<f64>,
    /// BigQuery's bytes billed; `None` where the warehouse bills otherwise.
    pub bytes_billed: Option<u64>,
    /// The tables of the store it writes.
    pub written_tables: Vec<WrittenTableRef>,
    /// Seconds since the job's most recent run.
    pub seconds_since_last_run: Option<u64>,
}

fn stringify_json(value: Option<&Value>, max_length: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => return String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    };
    utf16_prefix(&raw, max_length).to_string()
}

fn read_count_json(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u)
            } else if let Some(i) = n.as_i64() {
                (i >= 0).then_some(i as u64)
            } else {
                n.as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| v.floor() as u64)
            }
        }
        Value::String(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                return None;
            }
            if let Ok(u) = t.parse::<u64>() {
                return Some(u);
            }
            t.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.floor() as u64)
        }
        _ => None,
    }
}

fn read_f64_json(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && *v >= 0.0),
        Value::String(s) => {
            let t = js_trim(s);
            (!t.is_empty())
                .then(|| t.parse::<f64>().ok())
                .flatten()
                .filter(|v| v.is_finite() && *v >= 0.0)
        }
        _ => None,
    }
}

/// The team a query tag names (`readTeamOfTag`): JSON `{ "team": "..." }` or `team:finance` /
/// `team=finance`.
pub fn read_team_of_tag(tag: Option<&str>) -> Option<String> {
    let text = utf16_prefix(js_trim(tag?), 2_000);
    if text.is_empty() {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) {
        if let Some(team) = map
            .get("team")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|t| !t.is_empty())
        {
            return Some(utf16_prefix(team, MAX_NAME_LENGTH).to_string());
        }
        return None;
    }
    // `\bteam[:=]\s*([\w.-]+)` case-insensitive.
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        let is_word_before =
            i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !is_word_before
            && bytes[i..i + 4].eq_ignore_ascii_case(b"team")
            && matches!(bytes[i + 4], b':' | b'=')
        {
            let mut j = i + 5;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'.' | b'-'))
            {
                j += 1;
            }
            if j > start {
                let matched = &text[start..j];
                return Some(utf16_prefix(matched, MAX_NAME_LENGTH).to_string());
            }
        }
        i += 1;
    }
    None
}

/// A job's name, never its query's text (`nameJob`).
pub fn name_job(
    tag: Option<&str>,
    query_type: Option<&str>,
    written_table: Option<&str>,
    user: Option<&str>,
) -> String {
    let tag_text = tag
        .map(|t| utf16_prefix(js_trim(t), MAX_NAME_LENGTH).to_string())
        .unwrap_or_default();
    if !tag_text.is_empty() && !tag_text.starts_with('{') {
        return tag_text;
    }
    let qtype = query_type
        .map(|q| utf16_prefix(js_trim(q), MAX_NAME_LENGTH).to_uppercase())
        .filter(|q| !q.is_empty())
        .unwrap_or_else(|| "QUERY".to_string());
    if let Some(table) = written_table.filter(|t| !t.is_empty()) {
        return utf16_prefix(&format!("{qtype} {table}"), MAX_NAME_LENGTH).to_string();
    }
    let named = match user.filter(|u| !u.is_empty()) {
        Some(user) => format!("{qtype} by {user}"),
        None => qtype,
    };
    utf16_prefix(&named, MAX_NAME_LENGTH).to_string()
}

/// Parses a spend query row shared by Snowflake and BigQuery (`readSpendRow`).
pub fn read_spend_row(
    row: &Map<String, Value>,
    written: Vec<WrittenTableRef>,
) -> Option<CollectedJobSpend> {
    let job_key = stringify_json(row.get("job_key"), MAX_JOB_KEY_LENGTH);
    if job_key.is_empty() {
        return None;
    }
    let query_tag = {
        let s = stringify_json(row.get("query_tag"), 2_000);
        (!s.is_empty()).then_some(s)
    };
    let explicit_tag = {
        let s = stringify_json(row.get("tag"), 2_000);
        (!s.is_empty()).then_some(s)
    };
    let user = {
        let s = stringify_json(row.get("user_name"), MAX_SEEN_BY_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let query_type = {
        let s = stringify_json(row.get("query_type"), MAX_NAME_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let first_written = written.first().map(|w| format!("{}.{}", w.schema, w.table));
    let warehouse = {
        let s = stringify_json(row.get("warehouse_name"), MAX_NAME_LENGTH);
        (!s.is_empty()).then_some(s)
    };
    let team = {
        let s = stringify_json(row.get("team"), MAX_NAME_LENGTH);
        if !s.is_empty() {
            Some(s)
        } else {
            read_team_of_tag(query_tag.as_deref())
        }
    };
    Some(CollectedJobSpend {
        job_key,
        name: name_job(
            explicit_tag.as_deref().or(query_tag.as_deref()),
            query_type.as_deref(),
            first_written.as_deref(),
            user.as_deref(),
        ),
        user,
        warehouse,
        team,
        runs: read_count_json(row.get("runs")).unwrap_or(0),
        failed_runs: read_count_json(row.get("failed_runs")).unwrap_or(0),
        credits: read_f64_json(row.get("credits")),
        bytes_billed: read_count_json(row.get("bytes_billed")),
        written_tables: written
            .into_iter()
            .take(MAX_WRITTEN_TABLES_PER_JOB)
            .collect(),
        seconds_since_last_run: read_count_json(row.get("seconds_since_last_run")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_spend_row_and_serializes_with_camel_case_wire_keys() {
        let row = json!({
            "job_key": "hash-1",
            "query_tag": "{\"team\":\"analytics\"}",
            "query_type": "MERGE",
            "user_name": "DBT_SVC",
            "warehouse_name": "TRANSFORM_WH",
            "runs": "12",
            "failed_runs": 1,
            "credits": "3.5",
            "seconds_since_last_run": 90
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let job = read_spend_row(
            &row,
            vec![WrittenTableRef {
                schema: "PUBLIC".to_string(),
                table: "ORDERS".to_string(),
            }],
        );
        assert_eq!(
            job,
            Some(CollectedJobSpend {
                job_key: "hash-1".to_string(),
                name: "MERGE PUBLIC.ORDERS".to_string(),
                user: Some("DBT_SVC".to_string()),
                warehouse: Some("TRANSFORM_WH".to_string()),
                team: Some("analytics".to_string()),
                runs: 12,
                failed_runs: 1,
                credits: Some(3.5),
                bytes_billed: None,
                written_tables: vec![WrittenTableRef {
                    schema: "PUBLIC".to_string(),
                    table: "ORDERS".to_string(),
                }],
                seconds_since_last_run: Some(90),
            })
        );
        let wire = serde_json::to_value(&job).unwrap_or(Value::Null);
        assert_eq!(wire["jobKey"], json!("hash-1"));
        assert_eq!(wire["failedRuns"], json!(1));
        assert_eq!(wire["writtenTables"][0]["table"], json!("ORDERS"));
        assert_eq!(wire["secondsSinceLastRun"], json!(90));
    }
}
