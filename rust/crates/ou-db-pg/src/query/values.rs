//! Wire scalar unwrapping, bytea codecs, boolean parsing, and typed SQL parameter binding.

use super::*;
use crate::id_values::{invalid_id_in_data, invalid_id_in_query};
use crate::props::DbError;
use crate::stored_boolean::{not_a_boolean, to_stored_boolean};
use chrono::{DateTime, Utc};
use ou_schema_ir::PgColumnDescriptor;
use ou_wire::{whole_number, ObjectType};
use serde_json::{json, Value};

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

pub(super) fn value_to_plain_string(val: &Value) -> Result<String, DbError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        _ => Err(DbError::BadData(
            "Expected a scalar text, number, or boolean value.".to_string(),
        )),
    }
}

/// Decodes Node's `JSONFunctions` `Buffer` envelope:
/// `{"_type": "Buffer", "value": {"type": "Buffer", "data": [<0..=255>, ...]}}`.
/// Matches `ou_domain_core::file_uploads` (`buffer_bytes`) so what is scanned is what is stored.
pub fn decode_buffer_object(val: &Value) -> Option<Vec<u8>> {
    let map = val.as_object()?;
    if map.get("_type")?.as_str()? != "Buffer" {
        return None;
    }
    let inner = map.get("value")?.as_object()?;
    if inner.get("type")?.as_str()? != "Buffer" {
        return None;
    }
    inner
        .get("data")?
        .as_array()?
        .iter()
        .map(|item| u8::try_from(item.as_u64()?).ok())
        .collect()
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

/// Decodes a `bytea` column value from either Node's `JSONFunctions` `Buffer` wire envelope or a
/// base64 string (matching `JSONFunctions.deserializeValue` and
/// `DatabaseService.sanitizeCreateOrUpdate`, #14303).
pub fn decode_bytea_value(col_name: &str, val: &Value) -> Result<Vec<u8>, DbError> {
    if let Some(bytes) = decode_buffer_object(val) {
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

/// Encodes raw `bytea` bytes as Node's `JSONFunctions` `Buffer` wire object:
/// `{"_type": "Buffer", "value": {"type": "Buffer", "data": [<byte>, ...]}}`.
pub fn encode_bytea_wire(bytes: &[u8]) -> Value {
    let data: Vec<Value> = bytes.iter().map(|&b| Value::from(b)).collect();
    json!({
        "_type": "Buffer",
        "value": {
            "type": "Buffer",
            "data": data,
        }
    })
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

/// Binds a value according to `col.sql_type` into `ParamBinder`.
pub fn bind_column_value(
    col: &PgColumnDescriptor,
    raw: &Value,
    binder: &mut ParamBinder,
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
            Ok(binder.push(SqlParam::I64(whole_number_of(col.name, &val)?)))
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
            Ok(binder.push(SqlParam::Timestamp(ts)))
        }
        "jsonb" => Ok(binder.push(SqlParam::Json(val))),
        "bytea" => {
            let bytes = decode_bytea_value(col.name, &val)?;
            Ok(binder.push(SqlParam::Bytes(bytes)))
        }
        _ => {
            let s = value_to_plain_string(&val)?;
            Ok(binder.push(SqlParam::Text(s)))
        }
    }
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
    bind_column_value(col, raw, binder)
}

/// The whole number a value sent for `column` is.
fn whole_number_of(column: &str, value: &Value) -> Result<i64, DbError> {
    let number = match value {
        Value::Number(number) => whole_number(number),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
    number.ok_or_else(|| {
        let has_no_fraction = value.as_f64().is_some_and(|number| number.fract() == 0.0);
        let refusal = if has_no_fraction {
            "is too large a number"
        } else {
            "must be a whole number"
        };
        DbError::BadData(format!("{column} {refusal}."))
    })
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
        let mut value = ParamBinder::new();
        bind_column_value(col, item, &mut value)?;
        texts.push(match value.into_params().pop() {
            Some(SqlParam::Text(text)) => text,
            Some(SqlParam::I64(number)) => number.to_string(),
            Some(SqlParam::Bool(flag)) => flag.to_string(),
            Some(SqlParam::Timestamp(at)) => at.to_rfc3339(),
            _ => {
                return Err(DbError::BadData(
                    "Expected a scalar text, number, or boolean value.".to_string(),
                ))
            }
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
