//! SNMP OID and SNMP Table list validators (`SnmpOidListUtil.ts`, `SnmpTableListUtil.ts`,
//! `#16558`), enforced by the create and update hooks of `NetworkDeviceOidTemplate` and
//! `NetworkDevice`.

use ou_config::js;
use ou_db_pg::DbError;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// `MAX_OIDS_PER_TEMPLATE` (`SnmpOidListUtil.ts`).
pub(super) const MAX_OIDS_PER_TEMPLATE: usize = 150;
/// How many a device that is linked to a template may have of its own
/// (`MAX_DEVICE_SPECIFIC_OIDS`).
pub(crate) const MAX_OWN_OIDS_BESIDE_TEMPLATE: usize = 50;
/// The most OIDs that one device is asked for, its template's and its own
/// (`MAX_EFFECTIVE_OIDS_PER_DEVICE`).
pub const MAX_OIDS_PER_DEVICE: usize = MAX_OIDS_PER_TEMPLATE + MAX_OWN_OIDS_BESIDE_TEMPLATE;
/// `MAX_OID_NAME_LENGTH` (`SnmpOidListUtil.ts`).
const MAX_OID_NAME_LENGTH: usize = 100;

/// `MAX_TABLES_PER_TEMPLATE` (`SnmpTableListUtil.ts`).
pub(super) const MAX_TABLES_PER_TEMPLATE: usize = 10;
/// `MAX_DEVICE_SPECIFIC_TABLES` (`SnmpTableListUtil.ts`).
pub(crate) const MAX_OWN_TABLES_PER_DEVICE: usize = 10;
const MAX_COLUMNS_PER_TABLE: usize = 20;
const MAX_ROW_LABEL_COLUMNS: usize = 3;
const MAX_SNMP_TABLE_MAX_ROWS: i64 = 250;
const MAX_TABLE_NAME_LENGTH: usize = 100;
const MAX_TABLE_KEY_LENGTH: usize = 64;
const MAX_COLUMN_NAME_LENGTH: usize = 100;
const MAX_VALUE_LABELS_PER_COLUMN: usize = 50;
const MAX_VALUE_LABEL_LENGTH: usize = 100;
const MAX_HEALTHY_VALUES_PER_COLUMN: usize = 20;
const MAX_UNIT_LENGTH: usize = 20;
const MAX_COLUMN_SCALE_MAGNITUDE: f64 = 1_000_000.0;
const MAX_COLUMN_OFFSET_MAGNITUDE: f64 = 1_000_000.0;

const VALID_TABLE_KINDS: &[&str] = &[
    "Generic",
    "WifiRadio",
    "WifiSsid",
    "WifiAccessPoint",
    "VpnTunnel",
    "RoutingAdjacency",
    "Hardware",
];

const VALID_COLUMN_ROLES: &[&str] = &[
    "Status",
    "Band",
    "Channel",
    "ChannelWidth",
    "TxPower",
    "Clients",
    "NoiseFloor",
    "Utilization",
    "Ssid",
];

const VALID_VALUE_TYPES: &[&str] = &["Number", "Text"];

/// Strips surrounding whitespace and a single leading `.` (`SnmpOidListUtil.normalizeOid`).
pub fn normalize_oid(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed.strip_prefix('.').unwrap_or(trimmed).to_string()
}

/// Checks `^\d+(\.\d+)+$` on an already-normalized OID string (`SnmpOidListUtil.isValidOid`).
pub fn is_valid_oid(normalized: &str) -> bool {
    let mut parts = normalized.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut count = 1usize;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Normalizes a table key to `[a-z0-9_]+` capped at 64 chars (`SnmpTableListUtil.normalizeKey`).
pub fn normalize_table_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    trimmed.chars().take(MAX_TABLE_KEY_LENGTH).collect()
}

/// Sanitizes and validates an OID list (`SnmpOidListUtil.validateOidList`).
pub(crate) fn validate_oid_list(raw: &Value, max: usize, label: &str) -> Result<Value, DbError> {
    if raw.is_null() {
        return Ok(Value::Array(Vec::new()));
    }
    let Some(list) = raw.as_array() else {
        return Err(DbError::BadData(format!(
            "{label}: oids must be a list of OID entries."
        )));
    };

    let mut seen: HashSet<String> = HashSet::new();
    let mut sanitized: Vec<Value> = Vec::new();

    for entry in list {
        let Some(obj) = entry.as_object() else {
            return Err(DbError::BadData(format!(
                "{label}: each OID entry must be an object."
            )));
        };
        let raw_oid = obj.get("oid").and_then(Value::as_str).unwrap_or_default();
        let normalized = normalize_oid(raw_oid);
        if normalized.is_empty() {
            continue;
        }
        if !is_valid_oid(&normalized) {
            return Err(DbError::BadData(format!(
                "{label}: \"{raw_oid}\" is not a numeric OID. Use dotted numbers, for example 1.3.6.1.2.1.1.3.0."
            )));
        }
        if !seen.insert(normalized.clone()) {
            continue;
        }

        let mut cleaned = obj.clone();
        cleaned.insert("oid".to_string(), Value::String(normalized));
        if let Some(raw_name) = obj.get("name").and_then(Value::as_str) {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                cleaned.remove("name");
            } else {
                cleaned.insert(
                    "name".to_string(),
                    Value::String(truncate_chars(trimmed, MAX_OID_NAME_LENGTH)),
                );
            }
        }
        sanitized.push(Value::Object(cleaned));
    }

    if sanitized.len() > max {
        return Err(DbError::BadData(format!(
            "{label}: {} OIDs is more than the limit of {max}. Remove some, or move them to another template.",
            sanitized.len()
        )));
    }

    Ok(Value::Array(sanitized))
}

fn parse_adjustment(
    value: Option<&Value>,
    max_magnitude: f64,
    allow_zero: bool,
    what: &str,
) -> Result<Option<f64>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let parsed = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            if s.trim().is_empty() {
                return Ok(None);
            }
            s.trim().parse::<f64>().ok()
        }
        _ => None,
    };
    let Some(num) = parsed else {
        return Err(DbError::BadData(format!(
            "{what} must be a number{} between -{max_magnitude} and {max_magnitude}.",
            if allow_zero { "" } else { " other than 0" }
        )));
    };
    if !num.is_finite() || num.abs() > max_magnitude || (!allow_zero && num == 0.0) {
        return Err(DbError::BadData(format!(
            "{what} must be a number{} between -{max_magnitude} and {max_magnitude}.",
            if allow_zero { "" } else { " other than 0" }
        )));
    }
    Ok(Some(num))
}

fn parse_max_rows(value: Option<&Value>, what: &str) -> Result<Option<i64>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let parsed: Option<i64> = match val {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => {
            if s.trim().is_empty() {
                return Ok(None);
            }
            s.trim().parse::<i64>().ok()
        }
        _ => None,
    };
    match parsed {
        Some(n) if (1..=MAX_SNMP_TABLE_MAX_ROWS).contains(&n) => Ok(Some(n)),
        _ => Err(DbError::BadData(format!(
            "{what} must be a whole number from 1 to {MAX_SNMP_TABLE_MAX_ROWS}."
        ))),
    }
}

fn sanitize_table_column(
    column: &Map<String, Value>,
    oid: String,
    label: &str,
    table_name: &str,
) -> Result<Value, DbError> {
    let col_name = column
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, MAX_COLUMN_NAME_LENGTH))
        .unwrap_or_else(|| oid.clone());

    let mut out = Map::new();
    out.insert("oid".to_string(), Value::String(oid));
    out.insert("name".to_string(), Value::String(col_name.clone()));

    if let Some(desc) = column
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("description".to_string(), Value::String(desc.to_string()));
    }
    if let Some(unit) = column
        .get("unit")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert(
            "unit".to_string(),
            Value::String(truncate_chars(unit, MAX_UNIT_LENGTH)),
        );
    }
    if let Some(role) = column
        .get("role")
        .and_then(Value::as_str)
        .filter(|r| VALID_COLUMN_ROLES.contains(r))
    {
        out.insert("role".to_string(), Value::String(role.to_string()));
    }
    if let Some(vt) = column
        .get("valueType")
        .and_then(Value::as_str)
        .filter(|v| VALID_VALUE_TYPES.contains(v))
    {
        out.insert("valueType".to_string(), Value::String(vt.to_string()));
    }

    if let Some(labels_obj) = column.get("valueLabels").and_then(Value::as_object) {
        let mut cleaned_labels = Map::new();
        for (raw_k, raw_v) in labels_obj {
            if cleaned_labels.len() >= MAX_VALUE_LABELS_PER_COLUMN {
                break;
            }
            let k = raw_k.trim();
            let v_str = match raw_v {
                Value::String(s) => s.trim().to_string(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            if k.is_empty() || v_str.is_empty() {
                continue;
            }
            cleaned_labels.insert(
                truncate_chars(k, MAX_VALUE_LABEL_LENGTH),
                Value::String(truncate_chars(&v_str, MAX_VALUE_LABEL_LENGTH)),
            );
        }
        if !cleaned_labels.is_empty() {
            out.insert("valueLabels".to_string(), Value::Object(cleaned_labels));
        }
    }

    for field in ["noReadingValues", "healthyValues"] {
        if let Some(arr) = column.get(field).and_then(Value::as_array) {
            let mut vals: Vec<String> = Vec::new();
            for item in arr {
                let s = match item {
                    Value::String(s) => s.trim().to_string(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                if !s.is_empty() && !vals.contains(&s) {
                    vals.push(truncate_chars(&s, MAX_VALUE_LABEL_LENGTH));
                    if vals.len() >= MAX_HEALTHY_VALUES_PER_COLUMN {
                        break;
                    }
                }
            }
            if !vals.is_empty() {
                out.insert(
                    field.to_string(),
                    Value::Array(vals.into_iter().map(Value::String).collect()),
                );
            }
        }
    }

    if let Some(scale) = parse_adjustment(
        column.get("scale"),
        MAX_COLUMN_SCALE_MAGNITUDE,
        false,
        &format!("{label}: the scale of column \"{col_name}\" in table \"{table_name}\""),
    )? {
        if scale != 1.0 {
            out.insert("scale".to_string(), js::json_number(scale));
        }
    }

    if let Some(offset) = parse_adjustment(
        column.get("offset"),
        MAX_COLUMN_OFFSET_MAGNITUDE,
        true,
        &format!("{label}: the offset of column \"{col_name}\" in table \"{table_name}\""),
    )? {
        if offset != 0.0 {
            out.insert("offset".to_string(), js::json_number(offset));
        }
    }

    Ok(Value::Object(out))
}

/// Sanitizes and validates one SNMP table: its key and the table (`SnmpTableListUtil.validateTable`).
pub fn validate_single_table(
    table: &Map<String, Value>,
    label: &str,
) -> Result<(String, Value), DbError> {
    let name = table
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if name.is_empty() {
        return Err(DbError::BadData(format!(
            "{label}: every table needs a name."
        )));
    }
    if name.chars().count() > MAX_TABLE_NAME_LENGTH {
        let prefix = truncate_chars(name, 40);
        return Err(DbError::BadData(format!(
            "{label}: the table name \"{prefix}…\" is longer than {MAX_TABLE_NAME_LENGTH} characters."
        )));
    }

    let raw_key = table
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(name);
    let key = normalize_table_key(raw_key);
    if key.is_empty() {
        return Err(DbError::BadData(format!(
            "{label}: the table \"{name}\" needs a key made of letters or digits."
        )));
    }

    let kind = table
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| VALID_TABLE_KINDS.contains(k))
        .unwrap_or("Generic");

    let mut columns: Vec<Value> = Vec::new();
    let mut seen_column_oids: HashSet<String> = HashSet::new();
    if let Some(raw_cols) = table.get("columns").and_then(Value::as_array) {
        for col in raw_cols {
            let Some(col_obj) = col.as_object() else {
                continue;
            };
            let raw_oid = col_obj
                .get("oid")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let oid = normalize_oid(raw_oid);
            if oid.is_empty() {
                continue;
            }
            if !is_valid_oid(&oid) {
                return Err(DbError::BadData(format!(
                    "{label}: \"{raw_oid}\" in table \"{name}\" is not a numeric OID. Use the column's dotted OID, for example 1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9."
                )));
            }
            if !seen_column_oids.insert(oid.clone()) {
                continue;
            }
            columns.push(sanitize_table_column(col_obj, oid, label, name)?);
        }
    }

    if columns.is_empty() {
        return Err(DbError::BadData(format!(
            "{label}: the table \"{name}\" needs at least one column to collect."
        )));
    }

    let mut row_label_oids: Vec<String> = Vec::new();
    if let Some(raw_labels) = table.get("rowLabelColumnOids").and_then(Value::as_array) {
        for raw_val in raw_labels {
            let raw_oid = raw_val.as_str().unwrap_or_default();
            let oid = normalize_oid(raw_oid);
            if oid.is_empty() {
                continue;
            }
            if !is_valid_oid(&oid) {
                return Err(DbError::BadData(format!(
                    "{label}: the row name column \"{raw_oid}\" in table \"{name}\" is not a numeric OID."
                )));
            }
            if !row_label_oids.contains(&oid) {
                row_label_oids.push(oid);
            }
        }
    }

    if row_label_oids.len() > MAX_ROW_LABEL_COLUMNS {
        return Err(DbError::BadData(format!(
            "{label}: the table \"{name}\" names its rows from {} columns; use at most {MAX_ROW_LABEL_COLUMNS}.",
            row_label_oids.len()
        )));
    }

    let mut walked_oids: HashSet<&str> = HashSet::new();
    for oid in &row_label_oids {
        walked_oids.insert(oid.as_str());
    }
    for oid in &seen_column_oids {
        walked_oids.insert(oid.as_str());
    }
    if walked_oids.len() > MAX_COLUMNS_PER_TABLE {
        return Err(DbError::BadData(format!(
            "{label}: the table \"{name}\" walks {} columns, more than the limit of {MAX_COLUMNS_PER_TABLE}.",
            walked_oids.len()
        )));
    }

    let max_rows = parse_max_rows(
        table.get("maxRows"),
        &format!("{label}: the row limit of table \"{name}\""),
    )?;

    let mut out = Map::new();
    out.insert("key".to_string(), Value::String(key.clone()));
    out.insert("name".to_string(), Value::String(name.to_string()));
    if let Some(desc) = table
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("description".to_string(), Value::String(desc.to_string()));
    }
    out.insert("kind".to_string(), Value::String(kind.to_string()));
    if !row_label_oids.is_empty() {
        out.insert(
            "rowLabelColumnOids".to_string(),
            Value::Array(row_label_oids.iter().cloned().map(Value::String).collect()),
        );
    }
    if table.get("rowIndexIsText").and_then(Value::as_bool) == Some(true) {
        out.insert("rowIndexIsText".to_string(), Value::Bool(true));
    }
    if table.get("skipNameOnlyRows").and_then(Value::as_bool) == Some(true) {
        out.insert("skipNameOnlyRows".to_string(), Value::Bool(true));
    }
    if table.get("rowLabelsByIndex").and_then(Value::as_bool) == Some(true)
        && !row_label_oids.is_empty()
    {
        out.insert("rowLabelsByIndex".to_string(), Value::Bool(true));
    }
    out.insert("columns".to_string(), Value::Array(columns));
    if let Some(limit) = max_rows {
        out.insert("maxRows".to_string(), Value::Number(limit.into()));
    }

    Ok((key, Value::Object(out)))
}

/// Sanitizes and validates an SNMP table list (`SnmpTableListUtil.validateTableList`).
pub(crate) fn validate_table_list(raw: &Value, max: usize, label: &str) -> Result<Value, DbError> {
    if raw.is_null() {
        return Ok(Value::Array(Vec::new()));
    }
    let Some(list) = raw.as_array() else {
        return Err(DbError::BadData(format!(
            "{label}: tables must be a list of table definitions."
        )));
    };

    let mut sanitized: Vec<Value> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    for entry in list {
        let Some(table) = entry.as_object() else {
            return Err(DbError::BadData(format!(
                "{label}: each table definition must be an object."
            )));
        };
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let has_columns = table
            .get("columns")
            .and_then(Value::as_array)
            .is_some_and(|cols| {
                cols.iter().any(|c| {
                    c.get("oid")
                        .and_then(Value::as_str)
                        .is_some_and(|oid| !normalize_oid(oid).is_empty())
                })
            });

        if name.is_empty() && !has_columns {
            continue;
        }

        let (key, cleaned) = validate_single_table(table, label)?;
        if !seen_keys.insert(key.clone()) {
            return Err(DbError::BadData(format!(
                "{label}: two tables use the key \"{key}\". Give each table a different name or key."
            )));
        }
        sanitized.push(cleaned);
    }

    if sanitized.len() > max {
        return Err(DbError::BadData(format!(
            "{label}: {} tables is more than the limit of {max}. Remove some, or move them to another template.",
            sanitized.len()
        )));
    }

    Ok(Value::Array(sanitized))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oid_list_normalizes_dedups_and_rejects_non_numeric() {
        let ok = validate_oid_list(
            &json!([
                { "oid": ".1.3.6.1.2.1.1.3.0", "name": "  Uptime  " },
                { "oid": "1.3.6.1.2.1.1.3.0", "name": "Dup" },
                { "oid": "   " }
            ]),
            MAX_OIDS_PER_TEMPLATE,
            "OID Collection Template",
        );
        assert_eq!(
            ok.ok(),
            Some(json!([{ "oid": "1.3.6.1.2.1.1.3.0", "name": "Uptime" }]))
        );

        let bad = validate_oid_list(
            &json!([{ "oid": "sysUpTime.0" }]),
            MAX_OIDS_PER_TEMPLATE,
            "OID Collection Template",
        );
        assert!(matches!(bad, Err(DbError::BadData(msg)) if msg.contains("is not a numeric OID")));
    }

    #[test]
    fn table_list_validates_columns_keys_and_bounds() {
        let ok = validate_table_list(
            &json!([
                {
                    "name": "IPsec Tunnels",
                    "kind": "VpnTunnel",
                    "columns": [{ "oid": ".1.3.6.1.4.1.9.9.171.1.2.3.1.35", "name": "Status" }],
                    "maxRows": 100
                }
            ]),
            MAX_TABLES_PER_TEMPLATE,
            "OID Collection Template",
        );
        assert!(ok.is_ok());

        let bad_oid = validate_table_list(
            &json!([
                {
                    "name": "Bad Table",
                    "columns": [{ "oid": "not-an-oid" }]
                }
            ]),
            MAX_TABLES_PER_TEMPLATE,
            "OID Collection Template",
        );
        assert!(
            matches!(bad_oid, Err(DbError::BadData(msg)) if msg.contains("is not a numeric OID"))
        );

        let bad_rows = validate_table_list(
            &json!([
                {
                    "name": "Too Many Rows",
                    "columns": [{ "oid": "1.3.6.1.2.1.1.3.0" }],
                    "maxRows": 999
                }
            ]),
            MAX_TABLES_PER_TEMPLATE,
            "OID Collection Template",
        );
        assert!(
            matches!(bad_rows, Err(DbError::BadData(msg)) if msg.contains("whole number from 1 to 250"))
        );
    }
}
