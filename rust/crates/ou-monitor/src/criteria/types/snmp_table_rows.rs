//! The checks on the rows of an SNMP table (`SnmpTableCriteria`), with Node's words: the dashboard
//! shows them as the reason of an incident.

use super::infra_and_network::snmp_table_row_matches;
use super::snmp_value::SnmpValue;
use super::{cmp_bool, cmp_num, extra_check_on, extra_filter_type, filter_type, parse_float};
use crate::criteria::text_at;
use ou_config::js;
use ou_domain_core::hooks::snmp_oid_validation::{normalize_oid, normalize_table_key};
use ou_monitor_text::evaluation_sentence::EvaluationText;
use serde_json::{Map, Value};

/// The rows a reason names before it counts the rest.
const MAX_ROWS_NAMED: usize = 5;

/// The table of a walk with this key, also one that the walk could not read.
pub(super) fn table_with_key<'a>(walk: &'a Value, key: &str) -> Option<&'a Value> {
    let key = normalize_table_key(key);
    let tables = walk.get("tables")?.as_array()?;
    tables
        .iter()
        .find(|table| normalize_table_key(text_of(table, "key")) == key)
}

/// The table of a walk with this key. None when the walk did not read it: "no row matches" would
/// be a claim about a walk that never took place.
pub(crate) fn walked_table<'a>(walk: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    table_with_key(walk?, key).filter(|table| text_at(table, "failureCause").is_none())
}

/// The column a filter names by its OID or by its name.
fn column_of<'a>(table: &'a Value, wanted: &str) -> Option<&'a Value> {
    let oid = normalize_oid(wanted);
    let name = wanted.trim().to_lowercase();
    let columns = table.get("columns")?.as_array()?;
    let by_oid = columns
        .iter()
        .find(|column| normalize_oid(text_of(column, "oid")) == oid);
    by_oid.or_else(|| {
        let has_name = |column: &&Value| text_of(column, "name").to_lowercase() == name;
        columns.iter().find(has_name)
    })
}

/// Judges a table of the walk in `snmp`: the reason when the filter is met.
pub(super) fn judge_snmp_table_filter(
    snmp: Option<&Value>,
    filter: &Map<String, Value>,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<EvaluationText> {
    let options = filter.get("snmpMonitorOptions")?;
    let option = |name: &str| text_of(options, name);
    if let Some(Value::Object(tables)) = snmp.and_then(|snmp| snmp.get("tables")) {
        let rows = tables.get(option("tableKey"))?.as_array()?;
        return judge_bare_rows(rows, option("tableColumnOid"), check_on, ft, threshold);
    }
    let table = walked_table(snmp, option("tableKey"))?;
    let rows: Vec<&Value> = table
        .get("rows")?
        .as_array()?
        .iter()
        .filter(|row| snmp_table_row_matches(row, Some(option("tableRow"))))
        .collect();
    match check_on {
        extra_check_on::SNMP_TABLE_ROW_COUNT => {
            let count = rows.len();
            cmp_num(check_on, Some(count as f64), parse_float(threshold), ft)?;
            let (name, asked) = (text_of(table, "name"), filter_in_words(ft, threshold));
            Some(format!("SNMP table {name} has {count} row(s), which is {asked}.").into())
        }
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => judge_health(table, &rows, ft).map(Into::into),
        _ => judge_column(table, &rows, option("tableColumnOid"), ft, threshold).map(Into::into),
    }
}

/// "SNMP Table Value": the rows whose value in one column meets the filter.
fn judge_column(
    table: &Value,
    rows: &[&Value],
    column: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<String> {
    let column = column_of(table, column)?;
    let (oid, name) = (text_of(column, "oid"), text_of(column, "name"));
    let met: Vec<String> = rows
        .iter()
        .filter(|row| cell_meets(cell_of(row, oid), ft, threshold))
        .map(|row| {
            let shown = match (shown_of(row, oid), text_at(column, "unit")) {
                ("", _) => "(empty)".to_string(),
                (shown, Some(unit)) => format!("{shown} {unit}"),
                (shown, None) => shown.to_string(),
            };
            format!("{} ({name}: {shown})", text_of(row, "label"))
        })
        .collect();
    (!met.is_empty()).then(|| {
        format!(
            "{} row(s) of SNMP table {} where {name} {}: {}.",
            met.len(),
            text_of(table, "name"),
            filter_in_words(ft, threshold),
            first_rows(&met)
        )
    })
}

/// "SNMP Table Row Is Unhealthy": the rows with a status outside what their column calls healthy.
/// A table that calls nothing healthy is not judged.
fn judge_health(table: &Value, rows: &[&Value], ft: &str) -> Option<String> {
    let columns = table.get("columns")?.as_array()?;
    let judged: Vec<&Value> = columns
        .iter()
        .filter(|column| {
            let healthy = column.get("healthyValues").and_then(Value::as_array);
            healthy.is_some_and(|values| !values.is_empty())
        })
        .collect();
    if judged.is_empty() || rows.is_empty() {
        return None;
    }
    let unhealthy: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let states: Vec<String> = judged
                .iter()
                .filter(|column| {
                    let cell = cell_of(row, text_of(column, "oid"));
                    cell.and_then(|cell| cell.get("isHealthy")) == Some(&Value::Bool(false))
                })
                .map(|column| {
                    let shown = match shown_of(row, text_of(column, "oid")) {
                        "" => "(empty)",
                        shown => shown,
                    };
                    format!("{}: {shown}", text_of(column, "name"))
                })
                .collect();
            let label = text_of(row, "label");
            (!states.is_empty()).then(|| format!("{label} ({})", states.join(", ")))
        })
        .collect();
    let name = text_of(table, "name");
    match ft {
        filter_type::TRUE if !unhealthy.is_empty() => Some(format!(
            "{} unhealthy row(s) in SNMP table {name}: {}.",
            unhealthy.len(),
            first_rows(&unhealthy)
        )),
        filter_type::FALSE if unhealthy.is_empty() => {
            Some(format!("Every row in SNMP table {name} is healthy."))
        }
        _ => None,
    }
}

/// Judges rows that are no more than their values, as `{ [tableKey]: [{ [column]: value }] }`.
fn judge_bare_rows(
    rows: &[Value],
    column: &str,
    check_on: &str,
    ft: &str,
    threshold: Option<&Value>,
) -> Option<EvaluationText> {
    match check_on {
        extra_check_on::SNMP_TABLE_ROW_COUNT => {
            let count = rows.len() as f64;
            cmp_num(check_on, Some(count), parse_float(threshold), ft)
        }
        extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
            let is_unhealthy = |row: &Value| row.get("isUnhealthy") == Some(&Value::Bool(true));
            cmp_bool(check_on, Some(rows.iter().any(is_unhealthy)), ft)
        }
        _ => {
            let mut values = rows.iter().filter_map(|row| row.get(column));
            let is_met = values
                .any(|value| SnmpValue::of_text(&js::value_to_string(value)).meets(ft, threshold));
            is_met.then(|| format!("{check_on} is {}.", filter_in_words(ft, threshold)).into())
        }
    }
}

/// Whether a cell, or the lack of one, is what the filter asks for.
fn cell_meets(cell: Option<&Value>, ft: &str, threshold: Option<&Value>) -> bool {
    let part = |name: &str| cell?.get(name).filter(|value| !value.is_null());
    let raw = part("raw").map(js::value_to_string).unwrap_or_default();
    let value = SnmpValue {
        raw: &raw,
        display: part("display").and_then(Value::as_str).unwrap_or_default(),
        number: part("numeric").and_then(Value::as_f64),
    };
    value.meets(ft, threshold)
}

/// `greater than 90`.
fn filter_in_words(ft: &str, threshold: Option<&Value>) -> String {
    let words = ft.to_lowercase();
    match threshold.filter(|threshold| !threshold.is_null()) {
        Some(threshold)
            if ft != extra_filter_type::IS_EMPTY && ft != extra_filter_type::IS_NOT_EMPTY =>
        {
            format!("{words} {}", js::value_to_string(threshold))
                .trim()
                .to_string()
        }
        _ => words,
    }
}

fn first_rows(rows: &[String]) -> String {
    let named = rows.len().min(MAX_ROWS_NAMED);
    let mut text = rows[..named].join(", ");
    if rows.len() > named {
        text.push_str(&format!(", and {} more", rows.len() - named));
    }
    text
}

fn cell_of<'a>(row: &'a Value, oid: &str) -> Option<&'a Value> {
    row.get("cells")?.get(oid)
}

fn shown_of<'a>(row: &'a Value, oid: &str) -> &'a str {
    let shown = cell_of(row, oid).and_then(|cell| cell.get("display"));
    shown.and_then(Value::as_str).unwrap_or_default()
}

fn text_of<'a>(of: &'a Value, field: &str) -> &'a str {
    text_at(of, field).unwrap_or_default()
}
