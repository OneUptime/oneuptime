//! What a tool reads a project through, as its caller: the records through [`PgService`] with the
//! caller's permissions, and the telemetry through the analytics routes the dashboard reads, in
//! process, with the caller's credential. So a tool reads what the caller may open in the
//! dashboard, and nothing more: the labels, the owned records and the private incidents and
//! alerts are weighed where every other read weighs them.

use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, PgRow, PgService};
use ou_sandbox::js::value::string_to_number;
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};

use super::args::{iso, parse_date};
use super::error::ToolError;
use crate::api_client::McpApiClient;
use crate::caller::ToolCaller;

/// A page of rows a tool asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) skip: u32,
    pub(crate) limit: u32,
}

impl Page {
    /// The first `limit` rows.
    pub(crate) const fn first(limit: u32) -> Self {
        Self { skip: 0, limit }
    }
}

/// What a tool reads through, and as whom.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'a> {
    pub(crate) service: &'a PgService,
    pub(crate) api: &'a dyn McpApiClient,
    pub(crate) caller: &'a ToolCaller,
}

impl Reader<'_> {
    /// The project the tool reads.
    pub(crate) fn project_id(&self) -> &str {
        &self.caller.project_id
    }

    /// What the route `path` answers the caller for `body`.
    pub(crate) async fn post(&self, path: &str, body: Value) -> Result<Value, ToolError> {
        let response = self
            .api
            .post_json(path, body, &self.caller.headers)
            .await
            .map_err(ToolError::bad_data)?;
        if response.is_success() {
            Ok(response.body)
        } else {
            Err(ToolError::from_route(&response))
        }
    }

    /// The rows of the telemetry model `table` that `query` matches and the caller may read
    /// (Node's `AnalyticsDatabaseService.findBy`), with the columns of `select`.
    pub(crate) async fn telemetry(
        &self,
        table: &str,
        query: Value,
        select: &[&str],
        sort: Value,
        page: Page,
    ) -> Result<Vec<Map<String, Value>>, ToolError> {
        let crud_path = find_ch_table(table)
            .and_then(|table| table.crud_api_path)
            .ok_or_else(|| ToolError::bad_data(format!("{table} cannot be read.")))?;
        let select: Map<String, Value> = select
            .iter()
            .map(|column| ((*column).to_owned(), json!(true)))
            .collect();
        let Page { skip, limit } = page;
        let answer = self
            .post(
                &format!("/api{crud_path}/get-list?skip={skip}&limit={limit}"),
                json!({ "query": query, "select": select, "sort": sort }),
            )
            .await?;
        Ok(rows_of(&answer, "data"))
    }

    /// The records of `table` that `query` matches and the caller may read (Node's `findBy` with
    /// the caller's props).
    pub(crate) async fn records(
        &self,
        table: &str,
        query: Value,
        select: Value,
        sort: Value,
        page: Page,
    ) -> Result<Vec<PgRow>, ToolError> {
        let found = self
            .service
            .find_by(
                pg_table(table)?,
                object(query),
                Some(&object(select)),
                Some(&object(sort)),
                u64::from(page.skip),
                page.limit,
                &self.caller.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }
}

/// The table `name` of the schema.
pub(crate) fn pg_table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, ToolError> {
    find_table(name).ok_or_else(|| ToolError::bad_data(format!("{name} cannot be read.")))
}

/// The fields of a JSON object; none for anything else.
pub(crate) fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// The objects of the list `key` of an answer.
pub(crate) fn rows_of(answer: &Value, key: &str) -> Vec<Map<String, Value>> {
    answer
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_object)
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

/// A row's value without the wrapper the API sends an id, a date or a number in
/// (`{"_type": "ObjectID", "value": ...}`).
pub(crate) fn plain<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let value = row.get(key)?;
    let value = match value {
        Value::Object(wrapped) if wrapped.contains_key("_type") => wrapped.get("value")?,
        _ => value,
    };
    (!value.is_null()).then_some(value)
}

/// A row's text; a number as it is written. None when it has none, or an empty one.
pub(crate) fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    match plain(row, key)? {
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A row's number, as JavaScript's `Number` reads what a row holds: a number, or the text of one,
/// as ClickHouse sends a 64-bit one.
pub(crate) fn number(row: &Map<String, Value>, key: &str) -> Option<f64> {
    match plain(row, key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => Some(string_to_number(text)),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// A moment, however a store writes it: ISO 8601, ClickHouse's or PostgreSQL's text.
pub(crate) fn moment(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    // A date and time with no offset is UTC, as both databases keep them.
    let normalized = text.replacen(' ', "T", 1);
    let has_offset = normalized
        .get(10..)
        .is_some_and(|time| time.contains(['Z', '+', '-']));
    let has_time = normalized.contains('T');
    parse_date(&match (has_time, has_offset) {
        (true, false) => format!("{normalized}Z"),
        _ => normalized,
    })
}

/// A row's moment, as JavaScript writes one (`toISOString`); `null` when it has none.
pub(crate) fn moment_text(row: &Map<String, Value>, key: &str) -> Value {
    plain(row, key)
        .and_then(moment)
        .map_or(Value::Null, |at| json!(iso(at)))
}

/// A moment as the API's filters take one.
pub(crate) fn wire_date(at: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": iso(at) })
}

/// A filter that takes what is between two moments, both included (`InBetween`).
pub(crate) fn between(start: DateTime<Utc>, end: DateTime<Utc>) -> Value {
    json!({ "_type": "InBetween", "startValue": wire_date(start), "endValue": wire_date(end) })
}

/// JavaScript's `Math.round(n * 100) / 100`.
pub(crate) fn round2(number: f64) -> f64 {
    (number * 100.0 + 0.5).floor() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_read_however_a_store_writes_it() {
        for text in [
            "2026-01-02T03:04:05.678Z",
            "2026-01-02 03:04:05.678",
            "2026-01-02 03:04:05.678+00:00",
            "2026-01-02T05:04:05.678+02:00",
        ] {
            assert_eq!(
                moment(&json!(text)).map(iso).as_deref(),
                Some("2026-01-02T03:04:05.678Z"),
                "{text}"
            );
        }
        for nothing in [json!(""), json!("soon"), json!(5), Value::Null] {
            assert_eq!(moment(&nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_rows_values_come_without_their_wrappers() {
        let row = object(json!({
            "id": { "_type": "ObjectID", "value": "a1" },
            "time": { "_type": "DateTime", "value": "2026-01-02 03:04:05" },
            "duration": "1500000",
            "statusCode": 2,
            "empty": "",
            "none": null
        }));
        assert_eq!(text(&row, "id").as_deref(), Some("a1"));
        assert_eq!(moment_text(&row, "time"), json!("2026-01-02T03:04:05.000Z"));
        assert_eq!(number(&row, "duration"), Some(1_500_000.0));
        assert_eq!(number(&row, "statusCode"), Some(2.0));
        for key in ["empty", "none", "missing"] {
            assert_eq!(text(&row, key), None, "{key}");
            assert_eq!(moment_text(&row, key), Value::Null, "{key}");
        }
    }

    #[test]
    fn numbers_round_as_javascript_rounds_them() {
        for (number, wanted) in [(1.005, 1.0), (2.345, 2.35), (0.0, 0.0), (-1.555, -1.55)] {
            assert_eq!(round2(number), wanted, "{number}");
        }
    }
}
