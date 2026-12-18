//! The tables a database keeps refusing, skipped until their next try (Node's
//! `SkippedTables.ts`, at `9d77202ce4e`): a Dataverse table the app may not read, or one
//! Dataverse cannot count or describe. Kept on the store, and read strictly: what wrote it may
//! have been a probe.

use crate::data_observability::js::{clamp_utf16, date_parse, js_trim};
use crate::data_observability::read_scope::iso;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::HashSet;

/// The most tables a store remembers.
const MAX_SKIPPED_TABLES: usize = 200;
/// The most of the database's answer a skipped table keeps.
const MAX_REASON_LENGTH: usize = 300;
/// The longest table name kept.
const MAX_NAME_LENGTH: usize = 240;
/// How far ahead a next try may be: a day, and slack for a clock that is ahead.
const LONGEST_NEXT_TRY_IN_MINUTES: i64 = 24 * 60 + 60;
/// What can be skipped of a table.
const READS: [&str; 3] = ["RowCount", "Columns", "LastChange"];

fn read_time(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?
        .as_str()
        .filter(|text| text.encode_utf16().count() <= 40)?;
    DateTime::from_timestamp_millis(date_parse(text)?)
}

/// `readSkippedTables`, as a database's page lists them: the table, what is not read of it, the
/// database's answer and when it is asked again. One table and read is kept once, the first time
/// it is named.
pub fn skipped_tables_for_page(value: Option<&Value>, now: DateTime<Utc>) -> Vec<Value> {
    let Some(tables) = value
        .and_then(Value::as_object)
        .and_then(|item| item.get("tables"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let latest = now + Duration::minutes(LONGEST_NEXT_TRY_IN_MINUTES);
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut read = Vec::new();
    for raw in tables {
        let Some(item) = raw.as_object() else {
            continue;
        };
        let table = item.get("table").and_then(Value::as_str).map(js_trim);
        let kind = item
            .get("read")
            .and_then(Value::as_str)
            .filter(|kind| READS.contains(kind));
        let (Some(table), Some(kind), Some(_), Some(next_try_at)) = (
            table.filter(|table| !table.is_empty()),
            kind,
            read_time(item.get("since")),
            read_time(item.get("nextTryAt")),
        ) else {
            continue;
        };
        let table = clamp_utf16(table, MAX_NAME_LENGTH).into_owned();
        if !seen.insert((kind.to_string(), table.clone())) {
            continue;
        }
        let reason = item
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        read.push(json!({
            "table": table,
            "read": kind,
            "reason": clamp_utf16(reason, MAX_REASON_LENGTH),
            "nextTryAt": iso(next_try_at.min(latest)),
        }));
        if read.len() >= MAX_SKIPPED_TABLES {
            break;
        }
    }
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_skipped_table_is_read_strictly_and_once() {
        let now = at("2026-12-17T10:00:00Z");
        let value = json!({
            "fingerprint": "f",
            "tables": [
                { "table": " account ", "read": "RowCount", "reason": "No permission",
                  "since": "2026-12-17T09:00:00.000Z", "refusals": 1,
                  "nextTryAt": "2026-12-17T10:30:00.000Z" },
                // The same table and read again.
                { "table": "account", "read": "RowCount", "reason": "Again",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2026-12-17T10:30:00.000Z" },
                // A next try a year on is brought back to a day, and slack.
                { "table": "contact", "read": "Columns",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2027-12-17T10:30:00.000Z" },
                { "table": "lead", "read": "Everything",
                  "since": "2026-12-17T09:00:00.000Z", "nextTryAt": "2026-12-17T10:30:00.000Z" },
                { "table": "lead", "read": "Columns", "since": "yesterday",
                  "nextTryAt": "2026-12-17T10:30:00.000Z" },
                "quote"
            ]
        });
        assert_eq!(
            skipped_tables_for_page(Some(&value), now),
            vec![
                json!({ "table": "account", "read": "RowCount", "reason": "No permission",
                        "nextTryAt": "2026-12-17T10:30:00.000Z" }),
                json!({ "table": "contact", "read": "Columns", "reason": "",
                        "nextTryAt": "2026-12-18T11:00:00.000Z" }),
            ]
        );
        assert!(skipped_tables_for_page(None, now).is_empty());
        assert!(skipped_tables_for_page(Some(&json!([])), now).is_empty());
    }
}
