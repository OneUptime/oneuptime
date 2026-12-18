//! Reading what arrived, a page at a time (`ArrivalPaging.ts`): the security scans read the rows
//! of a window in the order they arrived, each page from the row after the last one the page
//! before read - never from an offset into the window, which skips rows when others are stored
//! meanwhile - and a scan that stops part way through a window keeps its place there, for the
//! next to go on from.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::{format_clickhouse_datetime, ChParamType, Statement};
use serde_json::{json, Map, Value};

/// Where a paged read goes on from: the arrival second of the last row read, and its values of
/// the columns the read is ordered by after it (`ArrivalPlace`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalPlace {
    /// The row's `createdAt`.
    pub created_at: DateTime<Utc>,
    /// Its keys.
    pub keys: Vec<String>,
}

/// A time as a scan's cursor and result keep it (`toISOString`).
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time a scan's cursor or result kept, none when it is no date.
pub fn read_iso(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str()?;
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A date as ClickHouse answers one (`readClickhouseDate`).
pub fn read_ch_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    ou_db_ch::parse_datetime_str(value?.as_str()?).ok()
}

/// ` ORDER BY createdAt ASC, ...` (`appendArrivalOrder`).
pub fn push_arrival_order(stmt: &mut Statement, columns: &[&str]) {
    stmt.push_sql(" ORDER BY createdAt ASC");
    for column in columns {
        stmt.push_sql(", ");
        stmt.push_sql(column);
        stmt.push_sql(" ASC");
    }
}

/// The condition of the rows after `after`, in that order (`appendAfterArrivalPlace`).
pub fn push_after_arrival_place(stmt: &mut Statement, columns: &[&str], after: &ArrivalPlace) {
    let created_at = format_clickhouse_datetime(after.created_at);
    stmt.push_sql(" AND createdAt >= ");
    stmt.push_param(ChParamType::DateTime, created_at.clone());
    stmt.push_sql(" AND (createdAt > ");
    stmt.push_param(ChParamType::DateTime, created_at);
    for (index, column) in columns.iter().enumerate() {
        stmt.push_sql(" OR (");
        for (before, key) in columns.iter().zip(&after.keys).take(index) {
            stmt.push_sql(before);
            stmt.push_sql(" = ");
            stmt.push_param(ChParamType::String, key.clone());
            stmt.push_sql(" AND ");
        }
        stmt.push_sql(column);
        stmt.push_sql(" > ");
        stmt.push_param(
            ChParamType::String,
            after.keys.get(index).cloned().unwrap_or_default(),
        );
        stmt.push_sql(")");
    }
    stmt.push_sql(")");
}

/// The place after a page (`readPageEnd`).
///
/// # Errors
///
/// When the page's last row does not say when it arrived or which row it is: the next page could
/// not be read from after it.
pub fn read_page_end(
    rows: &[Value],
    columns: &[&str],
    row_name: &str,
) -> Result<Option<ArrivalPlace>, String> {
    let Some(last) = rows.last() else {
        return Ok(None);
    };
    let keys: Option<Vec<String>> = columns
        .iter()
        .map(|column| last.get(column).and_then(Value::as_str).map(str::to_string))
        .collect();
    match (read_ch_date(last.get("createdAt")), keys) {
        (Some(created_at), Some(keys)) => Ok(Some(ArrivalPlace { created_at, keys })),
        _ => Err(format!(
            "A {row_name} the security scan read has no arrival time or no {}, so where the scan got to in its window cannot be kept.",
            columns.join(" or ")
        )),
    }
}

/// Where a scan stopped in a window (`PartialWindowPlace`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialWindow {
    /// The window's start, the scan's cursor; none when no window was left part read.
    pub start: Option<DateTime<Utc>>,
    /// How many of its rows were read.
    pub processed: u64,
    /// The last of them, when a page said which it was.
    pub after: Option<ArrivalPlace>,
}

impl PartialWindow {
    /// As a scan's result keeps it (`keepPartialWindowPlace`).
    pub fn write(&self, result: &mut Map<String, Value>) {
        let after = self.after.as_ref();
        result.insert(
            "partialWindowStart".into(),
            json!(self.start.map(iso).unwrap_or_default()),
        );
        result.insert("partialWindowProcessed".into(), json!(self.processed));
        result.insert(
            "partialWindowLastArrivedAt".into(),
            json!(after.map(|a| iso(a.created_at)).unwrap_or_default()),
        );
        result.insert(
            "partialWindowLastKeys".into(),
            json!(after.map(|a| a.keys.clone()).unwrap_or_default()),
        );
    }

    /// Where the last scan stopped in the window its cursor is at (`readPartialWindowPlace`):
    /// nothing when it stopped at the window's end, or in another window. `keys` is how many
    /// columns the read is ordered by after the arrival.
    pub fn read(previous: &Map<String, Value>, cursor: DateTime<Utc>, keys: usize) -> Self {
        if previous.get("partialWindowStart").and_then(Value::as_str) != Some(iso(cursor).as_str())
        {
            return Self::default();
        }
        let processed = previous
            .get("partialWindowProcessed")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(0, |n| n.trunc() as u64);
        let kept: Option<Vec<String>> = previous
            .get("partialWindowLastKeys")
            .and_then(Value::as_array)
            .and_then(|kept| {
                kept.iter()
                    .map(|key| key.as_str().map(str::to_string))
                    .collect()
            });
        let after = match (read_iso(previous.get("partialWindowLastArrivedAt")), kept) {
            (Some(created_at), Some(kept)) if kept.len() == keys => Some(ArrivalPlace {
                created_at,
                keys: kept,
            }),
            _ => None,
        };
        Self {
            start: Some(cursor),
            processed,
            after,
        }
    }
}

/// What a scan that cannot read which telemetry the project's ingestion budgets refused keeps of
/// it: what the last one knew (`RefusedTelemetryReader.observe`, when it cannot read either).
pub fn keep_refused_telemetry(previous: &Map<String, Value>, result: &mut Map<String, Value>) {
    for (key, none) in [
        ("refusedTelemetry", json!([])),
        ("refusedTelemetryObservation", Value::Null),
    ] {
        result.insert(key.into(), previous.get(key).cloned().unwrap_or(none));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_scan_goes_on_from_the_row_after_where_it_stopped_in_its_window() {
        let cursor = at("2026-01-01T00:00:00Z");
        let stopped = PartialWindow {
            start: Some(cursor),
            processed: 1000,
            after: Some(ArrivalPlace {
                created_at: at("2026-01-01T00:01:00Z"),
                keys: vec!["trace".to_string(), "span".to_string()],
            }),
        };
        let mut result = Map::new();
        stopped.write(&mut result);
        assert_eq!(PartialWindow::read(&result, cursor, 2), stopped);
        // Another window, or a place kept by a read of other columns.
        assert_eq!(
            PartialWindow::read(&result, cursor + Duration::minutes(5), 2),
            PartialWindow::default()
        );
        assert_eq!(PartialWindow::read(&result, cursor, 1).after, None);
        assert_eq!(PartialWindow::read(&result, cursor, 1).processed, 1000);
    }

    #[test]
    fn the_rows_after_a_place_are_those_after_it_in_the_reads_order() {
        let mut stmt = Statement::from_sql("");
        push_after_arrival_place(
            &mut stmt,
            &["traceId", "spanId"],
            &ArrivalPlace {
                created_at: at("2026-01-01T00:01:00Z"),
                keys: vec!["t".to_string(), "s".to_string()],
            },
        );
        assert_eq!(
            stmt.sql,
            " AND createdAt >= {p0:DateTime} AND (createdAt > {p1:DateTime} OR (traceId > {p2:String}) OR (traceId = {p3:String} AND spanId > {p4:String}))"
        );
        assert_eq!(stmt.params.get("p4").map(String::as_str), Some("s"));
    }

    #[test]
    fn a_page_that_cannot_say_where_it_ended_fails_rather_than_lose_rows() {
        let row = json!({ "createdAt": "2026-01-01 00:01:00", "_id": "a" });
        assert_eq!(
            read_page_end(std::slice::from_ref(&row), &["_id"], "log line")
                .map(|place| place.map(|p| p.keys)),
            Ok(Some(vec!["a".to_string()]))
        );
        let unnamed = json!({ "createdAt": "2026-01-01 00:01:00" });
        assert!(read_page_end(&[unnamed], &["_id"], "log line")
            .is_err_and(|e| e.contains("log line") && e.contains("_id")));
        assert_eq!(read_page_end(&[], &["_id"], "log line"), Ok(None));
    }
}
