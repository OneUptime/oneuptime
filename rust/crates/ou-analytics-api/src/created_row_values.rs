//! The values of a row sent to `POST /api/<table>`, as its table stores them.
//!
//! ClickHouse takes some wrong values without a word (3000000000 in an `Int32` column is
//! -1294967296) and refuses the others in words of its own. So each value is read here by the kind of its column, as
//! Node's `StatementGenerator` did (`CREATE_VALUE_WRITERS`), and one that is none of the kind is
//! refused with the name of the column and what it takes. Text that is no number is refused too,
//! where Node left it out without a word.

use chrono::{DateTime, Utc};
use ou_config::js::number_to_string;
use ou_db_ch::insert_partitions::table_rows_partition;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_str, unreadable_value,
    ClickHouseError, UnreadableValue,
};
use ou_schema_ir::{ChColumnDescriptor, ChTableDescriptor};
use ou_telemetry::inventory::js::parse_js_date;
use ou_telemetry::kept_names::{kept_name, MAX_NAME_CHARACTERS};
use ou_telemetry::kept_times::{is_time_kept, max_age_days};
use serde_json::{Map, Number, Value};

use crate::AnalyticsApiError;

/// The row to create in `table` of what was `sent`: every value as its column stores it, and the
/// model's defaults of the columns left out (Node's `checkRequiredFields`). A column that
/// ClickHouse works out of the others is left to it, and a `retentionDate` to the server, which
/// works it out of the row.
///
/// # Errors
///
/// A field the table does not have; else the first column, in the model's order, that has to be
/// sent and was not; else the first with a value that is none of its kind.
pub(crate) fn read_created_row(
    table: &ChTableDescriptor,
    mut sent: Map<String, Value>,
) -> Result<Map<String, Value>, AnalyticsApiError> {
    if let Some(key) = sent.keys().find(|key| table.find_column(key).is_none()) {
        return Err(AnalyticsApiError::BadData(format!(
            "Column {key} does not exist"
        )));
    }
    let columns: Vec<&ChColumnDescriptor> = table
        .column_order()
        .iter()
        .filter_map(|key| table.find_column(key))
        .collect();
    for column in &columns {
        if sent
            .get(column.key)
            .is_some_and(|value| is_no_value(column, value))
        {
            sent.remove(column.key);
        }
        if sent.contains_key(column.key)
            || !column.required
            || column.default_expression.is_some()
            || column.key == "retentionDate"
        {
            continue;
        }
        let default = column
            .documented_default
            .and_then(|json| serde_json::from_str(json).ok())
            .ok_or_else(|| AnalyticsApiError::BadData(format!("{} is required", column.key)))?;
        sent.insert(column.key.to_string(), default);
    }
    let mut row = Map::new();
    for column in &columns {
        let Some(value) = sent.remove(column.key) else {
            continue;
        };
        let value = stored(column.column_type, value).map_err(|wrong| match wrong {
            Wrong::Kind => refused(column.key, takes(column.column_type)),
            Wrong::Range(range) => refused(column.key, &range),
        })?;
        if is_of_a_key(table, column) && is_too_long(&value) {
            let takes = takes(column.column_type);
            let short = format!("{takes} of at most {MAX_NAME_CHARACTERS} characters");
            return Err(refused(column.key, &short));
        }
        if is_partition(table, column) && !is_kept(&value) {
            let days = max_age_days();
            let times = format!("a date and time between {days} days ago and tomorrow");
            return Err(refused(column.key, &times));
        }
        row.insert(column.key.to_string(), value);
    }
    Ok(row)
}

/// What a refusal of ClickHouse to store a row of `table` is told as. One about a value of the
/// row is the sender's to mend: ClickHouse refuses the row each time it is sent.
pub(crate) fn refused_row(table: &ChTableDescriptor, error: ClickHouseError) -> AnalyticsApiError {
    let Some(UnreadableValue { column }) = unreadable_value(&error) else {
        return error.into();
    };
    match column.and_then(|key| table.find_column(key)) {
        Some(column) => refused(column.key, takes(column.column_type)),
        None => {
            AnalyticsApiError::BadData("One of the values is not what its field takes.".to_string())
        }
    }
}

/// The names and the ids that a projection or a summary of a table is ordered by, beside those of
/// its own key.
const NAMES_OF_OTHER_KEYS: [&str; 9] = [
    "severityText",
    "serviceEntityKey",
    "hostEntityKey",
    "containerEntityKey",
    "k8sClusterEntityKey",
    "severityName",
    "className",
    "vendorName",
    "productName",
];

/// Whether `column` is of a key, whose texts ClickHouse holds in memory. What an indicator of a
/// threat intel feed matches is one, and no name: it may be the long address of a page.
fn is_of_a_key(table: &ChTableDescriptor, column: &ChColumnDescriptor) -> bool {
    if column.key == "indicatorValue" {
        return false;
    }
    table.primary_keys().contains(&column.key) || NAMES_OF_OTHER_KEYS.contains(&column.key)
}

/// Whether `value` is a longer text than is kept of a name or an id.
fn is_too_long(value: &Value) -> bool {
    let text = value.as_str();
    text.is_some_and(|text| kept_name(text).len() < text.len())
}

/// Whether ClickHouse keeps the rows of each day, or month, of `column` in parts of their own. A
/// `retentionDate` is the server's.
fn is_partition(table: &ChTableDescriptor, column: &ChColumnDescriptor) -> bool {
    let by_time = table_rows_partition(table.table_name);
    by_time.is_some_and(|by_time| by_time.column == column.key) && column.key != "retentionDate"
}

/// Whether rows are stored under the time `value`.
fn is_kept(value: &Value) -> bool {
    let time = value.as_str().map(parse_datetime_str);
    time.is_some_and(|time| time.is_ok_and(|time| is_time_kept(time, Utc::now())))
}

fn refused(column: &str, takes: &str) -> AnalyticsApiError {
    AnalyticsApiError::BadData(format!("Invalid value for {column}. It must be {takes}."))
}

/// What a column of this kind takes, as a refusal says it.
fn takes(column_type: &str) -> &'static str {
    match column_type {
        "Object ID" => "an ID",
        "Text" => "text",
        "Boolean" => "true or false",
        "Number" | "Big Number" | "Decimal" => "a number",
        "Long Number" | "UInt64" => "a whole number, or a string of its digits",
        "Date" | "DateTime64" => "a date and time",
        "JSON" => "JSON",
        "JSON Array" => "a list, as JSON",
        "Array of Big Numbers" | "Array of Decimals" => "a list of numbers",
        "Array of Text" => "a list of text values",
        "Map(String, String)" => "an object whose values are text",
        // An aggregate state, which only ClickHouse writes.
        _ => LEFT_OUT,
    }
}

const LEFT_OUT: &str = "left out, as the database computes it";

/// Whether `value` says nothing of `column`: null, and an empty text where the column holds no
/// text.
fn is_no_value(column: &ChColumnDescriptor, value: &Value) -> bool {
    let holds_text = matches!(column.column_type, "Object ID" | "Text");
    value.is_null() || !holds_text && value.as_str() == Some("")
}

/// Why a value is not stored.
enum Wrong {
    /// It is none of its column's kind.
    Kind,
    /// Its column holds only these.
    Range(String),
}

/// `value` as a column of this kind stores it.
fn stored(column_type: &str, value: Value) -> Result<Value, Wrong> {
    let read = match column_type {
        "Object ID" => text(untyped(value, "ObjectID")),
        "Text" => text(value),
        "Boolean" => boolean(&value).map(Value::from),
        "Number" => return whole(&value, i32::MIN, i32::MAX),
        "Big Number" => return whole(&value, i64::MIN, i64::MAX),
        "Long Number" if is_whole(&value) => return whole(&value, i128::MIN, i128::MAX),
        "UInt64" if is_whole(&value) => return whole(&value, u64::MIN, u64::MAX),
        "Decimal" => decimal(&value),
        "Date" => {
            let at = time(value).ok_or(Wrong::Kind)?;
            if u32::try_from(at.timestamp()).is_err() {
                return Err(Wrong::Range(
                    "a date and time between 1970 and 2105".to_string(),
                ));
            }
            Some(Value::from(format_clickhouse_datetime(at)))
        }
        "DateTime64" => {
            let at = time(value).ok_or(Wrong::Kind)?;
            if at.timestamp_nanos_opt().is_none() {
                return Err(Wrong::Range(
                    "a date and time between 1678 and 2261".to_string(),
                ));
            }
            Some(Value::from(format_clickhouse_datetime64(at)))
        }
        "JSON" => json(value).map(|json| Value::from(json.to_string())),
        "JSON Array" => json(value)
            .filter(Value::is_array)
            .map(|json| Value::from(json.to_string())),
        "Array of Big Numbers" => numbers(value, |item| whole(item, i64::MIN, i64::MAX).ok()),
        "Array of Decimals" => numbers(value, decimal),
        "Array of Text" => texts(value),
        "Map(String, String)" => text_map(value),
        _ => None,
    };
    read.ok_or(Wrong::Kind)
}

/// What a typed value of the API's own answers holds (`{"_type": "ObjectID", "value": "..."}`),
/// or `value` itself.
fn untyped(value: Value, kind: &str) -> Value {
    match value {
        Value::Object(mut typed) if typed.get("_type").and_then(Value::as_str) == Some(kind) => {
            typed.remove("value").unwrap_or_default()
        }
        other => other,
    }
}

/// Text, or a number or a boolean as text.
fn text(value: Value) -> Option<Value> {
    match value {
        Value::String(_) => Some(value),
        Value::Bool(is) => Some(Value::from(is.to_string())),
        Value::Number(number) => Some(Value::from(match number.as_f64() {
            Some(float) if number.is_f64() => number_to_string(float),
            _ => number.to_string(),
        })),
        _ => None,
    }
}

fn boolean(value: &Value) -> Option<bool> {
    let word = match value {
        Value::Bool(is) => return Some(*is),
        Value::Number(number) => number_to_string(number.as_f64()?),
        Value::String(text) => text.trim().to_ascii_lowercase(),
        _ => return None,
    };
    match word.as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// A number as it was sent, or as the text of it.
enum Sent {
    Whole(i128),
    Float(f64),
}

fn number(value: &Value) -> Option<Sent> {
    let float = match value {
        Value::Number(number) => {
            let whole = number
                .as_i64()
                .map(i128::from)
                .or_else(|| number.as_u64().map(i128::from));
            if let Some(whole) = whole {
                return Some(Sent::Whole(whole));
            }
            number.as_f64()?
        }
        Value::String(text) => {
            let text = text.trim();
            if let Ok(whole) = text.parse() {
                return Some(Sent::Whole(whole));
            }
            text.parse().ok()?
        }
        _ => return None,
    };
    float.is_finite().then_some(Sent::Float(float))
}

fn is_whole(value: &Value) -> bool {
    match number(value) {
        Some(Sent::Whole(_)) => true,
        Some(Sent::Float(float)) => float.fract() == 0.0,
        None => false,
    }
}

/// The number in `value` for a column that holds `least` up to `most`, without its decimals.
fn whole<T: Into<i128> + Copy + std::fmt::Display>(
    value: &Value,
    least: T,
    most: T,
) -> Result<Value, Wrong> {
    let whole = match number(value).ok_or(Wrong::Kind)? {
        Sent::Whole(whole) => Some(whole),
        // What no `i128` holds would become its largest number.
        Sent::Float(float) => (float.abs() < i128::MAX as f64).then_some(float.trunc() as i128),
    };
    let whole = whole
        .filter(|whole| (least.into()..=most.into()).contains(whole))
        .ok_or_else(|| Wrong::Range(format!("a number between {least} and {most}")))?;
    Ok(i64::try_from(whole)
        .map(Value::from)
        .or_else(|_| u64::try_from(whole).map(Value::from))
        // ClickHouse reads a longer number from the text of it.
        .unwrap_or_else(|_| Value::from(whole.to_string())))
}

fn decimal(value: &Value) -> Option<Value> {
    match number(value)? {
        Sent::Whole(whole) => match i64::try_from(whole) {
            Ok(whole) => Some(Value::from(whole)),
            Err(_) => Number::from_f64(whole as f64).map(Value::Number),
        },
        Sent::Float(float) => Number::from_f64(float).map(Value::Number),
    }
}

/// A time as programs write it: ISO 8601, with or without seconds, in UTC where it names no
/// zone, or as in a mail (`Wed, 16 Dec 2026 10:00:00 GMT`).
fn time(value: Value) -> Option<DateTime<Utc>> {
    let value = untyped(value, "DateTime");
    let text = value.as_str()?.trim();
    parse_datetime_str(text)
        .ok()
        .or_else(|| parse_js_date(text))
        .or_else(|| Some(DateTime::parse_from_rfc2822(text).ok()?.to_utc()))
}

/// JSON as it is, or in a text.
fn json(value: Value) -> Option<Value> {
    match value {
        Value::String(text) => serde_json::from_str(&text).ok(),
        other => Some(other),
    }
}

/// A list of what `item` reads. A missing number is 0.
fn numbers(value: Value, item: impl Fn(&Value) -> Option<Value>) -> Option<Value> {
    let read = |sent: &Value| match sent {
        Value::Null => Some(Value::from(0)),
        sent => item(sent),
    };
    let items: Option<Vec<Value>> = value.as_array()?.iter().map(read).collect();
    items.map(Value::Array)
}

/// A list of texts. A missing one is empty.
fn texts(value: Value) -> Option<Value> {
    let Value::Array(items) = value else {
        return None;
    };
    let read = |sent: Value| match sent {
        Value::Null => Some(Value::from("")),
        Value::String(_) => Some(sent),
        _ => None,
    };
    let items: Option<Vec<Value>> = items.into_iter().map(read).collect();
    items.map(Value::Array)
}

/// An object of texts. A key without a value is left out.
fn text_map(value: Value) -> Option<Value> {
    let Value::Object(mut entries) = value else {
        return None;
    };
    entries.retain(|_, value| !value.is_null());
    entries
        .values()
        .all(Value::is_string)
        .then_some(Value::Object(entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column of another kind would take no value, and a default that is none of its column's
    /// values would fail each create that leaves the column out.
    #[test]
    fn every_column_of_a_created_row_has_a_kind_and_a_default_of_it(
    ) -> Result<(), serde_json::Error> {
        let created = ou_schema_ir::ch_tables()
            .iter()
            .filter(|table| table.crud_api_path.is_some());
        let mut defaults = 0;
        for column in created.flat_map(ChTableDescriptor::columns) {
            assert_ne!(takes(column.column_type), LEFT_OUT, "{column:?}");
            if let Some(default) = column.documented_default {
                let default = serde_json::from_str(default)?;
                assert!(stored(column.column_type, default).is_ok(), "{column:?}");
                defaults += 1;
            }
        }
        assert!(defaults > 100, "{defaults}");
        Ok(())
    }
}
