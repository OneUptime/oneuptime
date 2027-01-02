//! Wire scalar unwrapping, bytea codecs, boolean parsing, and typed SQL parameter binding.

use super::*;
use crate::id_values::{invalid_id_in_data, invalid_id_in_query};
use crate::props::DbError;
use crate::stored_boolean::{not_a_boolean, to_stored_boolean};
use chrono::{DateTime, Utc};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use ou_wire::{
    bytes_of_buffer, contains_nul, storable_json, storable_text, whole_number, ObjectType,
};
use serde_json::{Map, Value};

/// Whether `tag` is one of the typed scalar OneUptime wire envelopes unwrapped by
/// [`unwrap_typed_wire_scalar`].
fn is_scalar_wire_envelope_tag(tag: &str) -> bool {
    matches!(
        ObjectType::parse(tag),
        Some(
            ObjectType::ObjectID
                | ObjectType::Decimal
                | ObjectType::Name
                | ObjectType::Email
                | ObjectType::Phone
                | ObjectType::Color
                | ObjectType::Domain
                | ObjectType::Version
                | ObjectType::IP
                | ObjectType::Route
                | ObjectType::URL
                | ObjectType::Permission
                | ObjectType::Port
                | ObjectType::Hostname
                | ObjectType::HashedString
                | ObjectType::DateTime
                | ObjectType::PositiveNumber
        )
    )
}

/// Whether `val` is a typed scalar wire envelope (`{"_type": "ObjectID", ...}`, etc.).
fn is_unwrapped_scalar_envelope(val: &Value) -> bool {
    val.as_object()
        .and_then(|map| map.get("_type"))
        .and_then(Value::as_str)
        .is_some_and(is_scalar_wire_envelope_tag)
}

/// Whether `val` is a OneUptime query operator envelope (`{"_type": "NotNull"}`, etc.).
fn is_query_operator_object(val: &Value) -> bool {
    val.as_object()
        .and_then(|map| map.get("_type"))
        .and_then(Value::as_str)
        .and_then(ObjectType::parse)
        .is_some_and(|tag| {
            matches!(
                tag,
                ObjectType::EqualTo
                    | ObjectType::EqualToOrNull
                    | ObjectType::NotEqual
                    | ObjectType::NotEqualOrNull
                    | ObjectType::GreaterThan
                    | ObjectType::GreaterThanOrEqual
                    | ObjectType::GreaterThanOrNull
                    | ObjectType::LessThan
                    | ObjectType::LessThanOrEqual
                    | ObjectType::LessThanOrNull
                    | ObjectType::InBetween
                    | ObjectType::NotNull
                    | ObjectType::IsNull
                    | ObjectType::Search
                    | ObjectType::MultiSearch
                    | ObjectType::Includes
                    | ObjectType::IncludesAll
                    | ObjectType::IncludesAnyOfGroups
                    | ObjectType::IncludesNone
                    | ObjectType::IncludesNoneOrNull
                    | ObjectType::StartsWith
                    | ObjectType::EndsWith
                    | ObjectType::NotContains
                    | ObjectType::Wildcard
                    | ObjectType::NotWildcard
                    | ObjectType::OnWatchlist
                    | ObjectType::NotOnWatchlist
                    | ObjectType::OwnedBy
                    | ObjectType::LinkedTo
                    | ObjectType::FilterGroups
            )
        })
}

/// Whether writing a plain JSON object or array to `col` serializes it as JSON text, matching
/// Node's TypeORM/`pg` driver for freeform text columns without relaxing typed, hashed, or
/// encrypted string columns.
pub(crate) fn accepts_json_text_on_write(col: &PgColumnDescriptor) -> bool {
    matches!(col.sql_type, "text" | "varchar")
        && !col.hashed
        && !col.encrypted
        && matches!(
            col.column_type,
            None | Some(
                "Text"
                    | "Long Text"
                    | "Very Long Text"
                    | "Description"
                    | "Markdown"
                    | "HTML"
                    | "CSS"
                    | "JavaSCript"
            )
        )
}

/// Serializes a plain JSON object or array into compact JSON text when `col` is a freeform text
/// column and `raw` is not a malformed scalar wire envelope or query operator.
pub(crate) fn json_text_for_write(col: &PgColumnDescriptor, raw: &Value) -> Option<String> {
    if !accepts_json_text_on_write(col)
        || !(raw.is_object() || raw.is_array())
        || is_unwrapped_scalar_envelope(raw)
        || is_query_operator_object(raw)
    {
        return None;
    }
    serde_json::to_string(raw).ok()
}

/// Normalizes plain JSON objects and arrays written into freeform text columns into their compact
/// JSON text form so length checks, hooks, returned records, and in-memory executors observe the
/// exact text persisted to PostgreSQL.
pub(crate) fn stringify_json_text_columns(table: &PgTableDescriptor, row: &mut Map<String, Value>) {
    for (key, val) in row.iter_mut() {
        let Some(col) = table.find_column(key) else {
            continue;
        };
        if let Some(text) = json_text_for_write(col, val) {
            *val = Value::String(text);
        }
    }
}

/// Replaces embedded NUL bytes (`\0`) with `U+FFFD` in non-binary columns written to PostgreSQL so
/// length checks, uniqueness checks, hooks, returned records, and in-memory executors observe the
/// exact cleaned values persisted by [`bind_column_value`] (#21751).
pub(crate) fn clean_nul_write_columns(table: &PgTableDescriptor, row: &mut Map<String, Value>) {
    for (key, val) in row.iter_mut() {
        let Some(col) = table.find_column(key) else {
            continue;
        };
        if val.is_null() || col.sql_type == "bytea" || col.encrypted || col.hashed {
            continue;
        }
        match col.sql_type {
            "jsonb" | "json" => {
                if contains_nul(val) {
                    *val = storable_json(val).into_owned();
                }
            }
            "uuid" | "boolean" | "integer" | "int4" | "smallint" | "bigint" | "decimal"
            | "numeric" | "timestamptz" => {}
            _ => match val {
                Value::String(text) if text.contains('\0') => {
                    *text = storable_text(text).into_owned();
                }
                Value::Object(map) => {
                    let is_scalar = map
                        .get("_type")
                        .and_then(Value::as_str)
                        .is_some_and(is_scalar_wire_envelope_tag);
                    if is_scalar {
                        if let Some(Value::String(text)) = map.get_mut("value") {
                            if text.contains('\0') {
                                *text = storable_text(text).into_owned();
                            }
                        }
                    }
                }
                _ => {}
            },
        }
    }
}

fn not_a_scalar_value(column: &str) -> DbError {
    DbError::BadData(format!(
        "Invalid value for column '{column}'. Expected a scalar text, number, or boolean value."
    ))
}

/// Unwraps typed scalar OneUptime wire envelopes (`ObjectID`, `Name`, `Email`, `DateTime`, `Port`, etc.).
pub fn unwrap_typed_wire_scalar(val: &Value) -> Result<Value, DbError> {
    let Some(map) = val.as_object() else {
        return Ok(val.clone());
    };
    let Some(tag) = map.get("_type").and_then(Value::as_str) else {
        return Ok(val.clone());
    };
    match ObjectType::parse(tag) {
        Some(
            ObjectType::ObjectID
            | ObjectType::Decimal
            | ObjectType::Name
            | ObjectType::Email
            | ObjectType::Phone
            | ObjectType::Color
            | ObjectType::Domain
            | ObjectType::Version
            | ObjectType::IP
            | ObjectType::Route
            | ObjectType::URL
            | ObjectType::Permission
            | ObjectType::Port
            | ObjectType::Hostname
            | ObjectType::HashedString
            | ObjectType::DateTime
            | ObjectType::PositiveNumber,
        ) => Ok(map.get("value").cloned().unwrap_or(Value::Null)),
        Some(
            ObjectType::Recurring
            | ObjectType::RestrictionTimes
            | ObjectType::MonitorSteps
            | ObjectType::MonitorStep
            | ObjectType::MonitorCriteria
            | ObjectType::MonitorCriteriaInstance
            | ObjectType::DashboardComponent
            | ObjectType::DashboardViewConfig
            | ObjectType::Buffer,
        ) => Ok(val.clone()),
        _ => Ok(val.clone()),
    }
}

/// Whether an envelope holds anything beside its type and its value. Only the value is stored, and
/// whoever checks the write could read another record, or another value, in what else there is.
pub(crate) fn holds_more_than_its_value(envelope: &Map<String, Value>) -> bool {
    // A hash may say that it is one.
    let may_be_hashed =
        envelope.get("_type").and_then(Value::as_str) == Some(ObjectType::HashedString.as_str());
    let is_expected = |key: &String| {
        matches!(key.as_str(), "_type" | "value") || may_be_hashed && key == "isHashed"
    };
    !envelope.keys().all(is_expected)
}

/// What a write that sends `raw` in an envelope stores of it in `column`, and `None` for a value in
/// none. One that holds more than its value, or another envelope in it, is refused.
pub(crate) fn out_of_envelope(
    column: &PgColumnDescriptor,
    raw: &Value,
) -> Result<Option<Value>, DbError> {
    let Some(envelope) = raw
        .as_object()
        .filter(|_| is_unwrapped_scalar_envelope(raw))
    else {
        return Ok(None);
    };
    let value = unwrap_typed_wire_scalar(raw)?;
    if holds_more_than_its_value(envelope) || is_unwrapped_scalar_envelope(&value) {
        return Err(DbError::BadData(format!(
            "Invalid value for column '{}'. Send the value itself, or an object with its _type and its value and nothing else.",
            column.name
        )));
    }
    Ok(Some(value))
}

pub(super) fn value_to_plain_string(column: &str, val: &Value) -> Result<String, DbError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(not_a_scalar_value(column)),
    }
}

/// Decodes a standard or URL-safe RFC 4648 base64 string (ignoring ASCII whitespace, supporting
/// optional `=` padding) into raw bytes.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len());
    let mut padding_seen = false;
    let mut pad_count = 0usize;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            padding_seen = true;
            pad_count += 1;
            if pad_count > 2 {
                return None;
            }
            continue;
        }
        if padding_seen {
            return None;
        }
        let v = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return None;
    }
    if pad_count > 0 && !(vals.len() + pad_count).is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let (chunks, rem) = vals.as_chunks::<4>();
    for chunk in chunks {
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        out.push((chunk[1] << 4) | (chunk[2] >> 2));
        out.push((chunk[2] << 6) | chunk[3]);
    }
    match rem.len() {
        0 => {}
        2 => {
            out.push((rem[0] << 2) | (rem[1] >> 4));
        }
        3 => {
            out.push((rem[0] << 2) | (rem[1] >> 4));
            out.push((rem[1] << 4) | (rem[2] >> 2));
        }
        _ => return None,
    }
    Some(out)
}

/// Decodes a `bytea` column value from either a `Buffer` ([`bytes_of_buffer`], which the malware
/// scan reads too: what is scanned is what is stored) or a base64 string (matching `JSONFunctions.deserializeValue` and
/// `DatabaseService.sanitizeCreateOrUpdate`, #14303).
pub fn decode_bytea_value(col_name: &str, val: &Value) -> Result<Vec<u8>, DbError> {
    if let Some(bytes) = bytes_of_buffer(val) {
        return Ok(bytes);
    }
    if let Some(encoded) = val.as_str() {
        return decode_base64(encoded).ok_or_else(|| {
            DbError::BadData(format!(
                "Invalid base64 binary value for column '{col_name}'."
            ))
        });
    }
    Err(DbError::BadData(format!(
        "Invalid binary value for column '{col_name}'. Expected a Buffer object or base64 string."
    )))
}

/// Decodes PostgreSQL `row_to_json` hex-encoded `bytea` output (`"\\x..."`) into raw bytes.
pub fn decode_pg_bytea_hex(raw: &str) -> Option<Vec<u8>> {
    let hex_part = raw.strip_prefix("\\x")?;
    hex::decode(hex_part).ok()
}

/// What a write of `raw` to a boolean column stores, as [`bind_column_value`] binds it: `None`
/// for null, and for a value the write refuses. A hook that weighs a flag a write sets reads it
/// here, so a `"false"` or a `0` is weighed as the `false` it is written as.
pub fn written_boolean(raw: &Value) -> Option<bool> {
    to_stored_boolean(Some(&unwrap_typed_wire_scalar(raw).ok()?))
}

/// Binds a value according to `col.sql_type` into `ParamBinder` for an `INSERT` or `UPDATE`.
pub fn bind_column_value(
    col: &PgColumnDescriptor,
    raw: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    bind_value(col, raw, binder, true)
}

fn bind_value(
    col: &PgColumnDescriptor,
    raw: &Value,
    binder: &mut ParamBinder,
    allow_json_text: bool,
) -> Result<String, DbError> {
    let val = unwrap_typed_wire_scalar(raw)?;
    match col.sql_type {
        "integer" | "int4" | "smallint" | "bigint" if val.is_null() => {
            Ok(binder.push(SqlParam::NullI64))
        }
        _ if val.is_null() => Ok(binder.push(SqlParam::Null)),
        "uuid" => {
            let uuid = extract_uuid(&val).map_err(|_| invalid_id_in_data(col.name, raw))?;
            Ok(binder.push(SqlParam::Uuid(uuid)))
        }
        "boolean" => {
            let b = to_stored_boolean(Some(&val)).ok_or_else(|| not_a_boolean(col.name))?;
            Ok(binder.push(SqlParam::Bool(b)))
        }
        "integer" | "int4" | "smallint" | "bigint" => {
            Ok(binder.push(SqlParam::I64(whole_number_of(col, &val, allow_json_text)?)))
        }
        "decimal" | "numeric" => {
            let n = match &val {
                Value::Number(num) => num.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            }
            .filter(|f| f.is_finite())
            .ok_or_else(|| {
                DbError::BadData(format!("Invalid numeric value for column '{}'.", col.name))
            })?;
            // Bind as text cast to `numeric` rather than `float8`, so Postgres preserves all
            // significant digits of IEEE-754 f64 (matching Node's `pg` driver) instead of
            // rounding to 15 digits during `float8 -> numeric` conversion.
            Ok(format!(
                "{}::numeric",
                binder.push(SqlParam::Text(n.to_string()))
            ))
        }
        "timestamptz" => {
            let s = val.as_str().ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid timestamp value for column '{}'.",
                    col.name
                ))
            })?;
            let ts = parse_timestamp(s).ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid ISO-8601 timestamp \"{s}\" for column '{}'.",
                    col.name
                ))
            })?;
            // A job that counts on from a date at the far end of what one can hold finds none, so
            // no write keeps one. A filter may be compared with any.
            if allow_json_text && !ou_tz::is_on_calendar(ts) {
                return Err(DbError::BadData(format!(
                    "{} must be a date from the year 1 to the year 9999.",
                    col.name
                )));
            }
            Ok(binder.push(SqlParam::Timestamp(ts)))
        }
        "jsonb" => Ok(binder.push(SqlParam::Json(storable_json(&val).into_owned()))),
        "bytea" => {
            let bytes = decode_bytea_value(col.name, &val)?;
            Ok(binder.push(SqlParam::Bytes(bytes)))
        }
        _ => {
            if allow_json_text {
                if let Some(json_text) = json_text_for_write(col, raw) {
                    return Ok(binder.push(SqlParam::Text(storable_text(&json_text).into_owned())));
                }
            }
            let s = value_to_plain_string(col.name, &val)?;
            Ok(binder.push(SqlParam::Text(storable_text(&s).into_owned())))
        }
    }
}

/// Refuses a null byte (`U+0000`) in a filter value with `400 BadData` instead of sending it
/// to PostgreSQL where it would fail the statement with `500` (#21751).
pub(super) fn reject_nul_in_filter_value(col_name: &str, raw: &Value) -> Result<(), DbError> {
    if contains_nul(raw) {
        return Err(DbError::BadData(format!(
            "Filter value for '{col_name}' cannot contain a null byte."
        )));
    }
    Ok(())
}

/// Binds a value a filter compares `col` with.
pub(super) fn bind_compared_value(
    col: &PgColumnDescriptor,
    raw: &Value,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if col.sql_type == "uuid" && !raw.is_null() && extract_uuid(raw).is_err() {
        return Err(invalid_id_in_query(col.name, raw));
    }
    if col.sql_type != "bytea" {
        reject_nul_in_filter_value(col.name, raw)?;
    }
    bind_value(col, raw, binder, false)
}

/// Formats a signed integer with thousands separators (e.g. `2,147,483,647`).
fn format_int_with_commas(value: i64) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The whole number a value sent for `col` is; when `enforce_sql_int_range` is set (writes),
/// refuses values outside the column's SQL integer type (`smallint`, `integer`/`int4`, `bigint`).
fn whole_number_of(
    col: &PgColumnDescriptor,
    value: &Value,
    enforce_sql_int_range: bool,
) -> Result<i64, DbError> {
    let number = match value {
        Value::Number(number) => whole_number(number),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
    let n = number.ok_or_else(|| {
        let has_no_fraction = value.as_f64().is_some_and(|number| number.fract() == 0.0);
        let refusal = if has_no_fraction {
            "is too large a number"
        } else {
            "must be a whole number"
        };
        DbError::BadData(format!("{} {refusal}.", col.name))
    })?;
    if enforce_sql_int_range {
        let bounds = match col.sql_type {
            "smallint" => Some((i64::from(i16::MIN), i64::from(i16::MAX))),
            "integer" | "int4" => Some((i64::from(i32::MIN), i64::from(i32::MAX))),
            _ => None,
        };
        if let Some((min, max)) = bounds {
            if n > max {
                return Err(DbError::BadData(format!(
                    "{} is too large a number, at most {}.",
                    col.name,
                    format_int_with_commas(max)
                )));
            }
            if n < min {
                return Err(DbError::BadData(format!(
                    "{} is too small a number, at least {}.",
                    col.name,
                    format_int_with_commas(min)
                )));
            }
        }
    }
    Ok(n)
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f%#z",
        "%Y-%m-%d %H:%M:%S%.f%#z",
        "%Y-%m-%dT%H:%M%#z",
        "%Y-%m-%d %H:%M%#z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date
            .and_hms_opt(0, 0, 0)
            .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
    }
    None
}

/// Binds a list a column is compared with, as a list of the column's own type: PostgreSQL has
/// no `integer = text`. Each value is read as `bind_column_value` reads one.
pub(super) fn bind_column_array(
    col: &PgColumnDescriptor,
    items: &[Value],
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    if col.sql_type == "uuid" {
        let uuids = parse_uuid_list(col.name, items)?;
        let p = binder.push(SqlParam::UuidArray(uuids));
        return Ok(format!("{p}::uuid[]"));
    }
    let mut texts = Vec::with_capacity(items.len());
    for item in items {
        if col.sql_type != "bytea" {
            reject_nul_in_filter_value(col.name, item)?;
        }
        let mut value = ParamBinder::new();
        bind_value(col, item, &mut value, false)?;
        texts.push(match value.into_params().pop() {
            Some(SqlParam::Text(text)) => text,
            Some(SqlParam::I64(number)) => number.to_string(),
            Some(SqlParam::Bool(flag)) => flag.to_string(),
            Some(SqlParam::Timestamp(at)) => at.to_rfc3339(),
            _ => return Err(not_a_scalar_value(col.name)),
        });
    }
    let p = binder.push(SqlParam::TextArray(texts));
    let as_the_columns = match col.sql_type {
        "integer" | "int4" | "smallint" | "bigint" => "::bigint[]",
        "decimal" | "numeric" => "::numeric[]",
        "boolean" => "::boolean[]",
        "timestamptz" => "::timestamptz[]",
        _ => "",
    };
    Ok(format!("{p}::text[]{as_the_columns}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    /// What counts on from a stored date finds none past the far end of what one can hold.
    #[test]
    fn a_write_keeps_no_date_the_calendar_does_not_hold() -> Result<(), DbError> {
        let column = find_table("ScheduledMaintenance")
            .and_then(|events| events.find_column("endsAt"))
            .ok_or_else(|| DbError::Database("no endsAt".into()))?;
        let write = |date: &str| {
            let typed = json!({ "_type": "DateTime", "value": date });
            let bound = bind_column_value(column, &typed, &mut ParamBinder::new());
            assert_eq!(
                bound,
                bind_column_value(column, &json!(date), &mut ParamBinder::new())
            );
            bound
        };
        for kept in [
            "0001-01-01T00:00:00Z",
            "2026-12-31T23:59:59Z",
            "9999-12-31T23:59:59.999Z",
            // 31 December 9999, 23:59 in New York, as the Dashboard sends it.
            "+010000-01-01T04:59:00.000Z",
        ] {
            assert_eq!(write(kept), Ok("$1".to_string()), "{kept}");
        }
        for refused in [
            "-000001-01-01T00:00:00.000Z",
            "+010000-01-02T00:00:00.000Z",
            "+262142-12-31",
            "+262142-12-31T23:59:59Z",
        ] {
            let said = "endsAt must be a date from the year 1 to the year 9999.";
            assert_eq!(
                write(refused),
                Err(DbError::BadData(said.into())),
                "{refused}"
            );
            let compared = bind_compared_value(column, &json!(refused), &mut ParamBinder::new());
            assert_eq!(compared, Ok("$1".to_string()), "{refused}");
        }
        Ok(())
    }

    #[test]
    fn bind_column_value_replaces_null_bytes_in_text_and_jsonb() -> Result<(), DbError> {
        let alert = find_table("Alert").ok_or_else(|| DbError::Database("no Alert".into()))?;
        let title_col = alert
            .find_column("title")
            .ok_or_else(|| DbError::Database("no title".into()))?;
        let labels_col = alert
            .find_column("seriesLabels")
            .ok_or_else(|| DbError::Database("no seriesLabels".into()))?;

        let mut binder = ParamBinder::new();
        bind_column_value(title_col, &json!("ro\0ot"), &mut binder)?;
        bind_column_value(
            labels_col,
            &json!({ "user\0": "ro\0ot", "nested": ["a\0b"] }),
            &mut binder,
        )?;
        let params = binder.into_params();
        assert_eq!(params[0], SqlParam::Text("ro\u{FFFD}ot".to_string()));
        assert_eq!(
            params[1],
            SqlParam::Json(json!({ "user\u{FFFD}": "ro\u{FFFD}ot", "nested": ["a\u{FFFD}b"] }))
        );
        Ok(())
    }
}
