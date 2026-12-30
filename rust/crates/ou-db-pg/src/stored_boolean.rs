//! The switches of a write as PostgreSQL stores them (Node's `BooleanColumnValue`).
//!
//! PostgreSQL reads a switch sent as text or as a number - "true", "yes", "on", 1 - as the boolean
//! it means. A check that waits for `true` and is handed "true" would let through the very write it
//! guards, so a write's switches are made the booleans it stores before anything reads the write,
//! and a value that is no switch is refused.

use crate::metadata::find_column;
use crate::props::DbError;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};

/// Node's `toStoredBoolean`: the switch PostgreSQL stores a value as - a boolean, 1 or 0, or a
/// literal it reads as one (`boolin`: true, yes, on, 1 and false, no, off, 0, and their
/// starts, in any case and with white space around them) - and `None` for a value it is not.
pub fn to_stored_boolean(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => {
            let number = number.as_f64()?;
            if number == 1.0 {
                Some(true)
            } else if number == 0.0 {
                Some(false)
            } else {
                None
            }
        }
        Value::String(text) => {
            let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r');
            let text = text.trim_matches(space).to_lowercase();
            if text.is_empty() {
                None
            } else if text == "1" || text == "on" {
                Some(true)
            } else if text == "0" || text == "off" || text == "of" {
                Some(false)
            } else if ["true", "yes"].iter().any(|word| word.starts_with(&text)) {
                Some(true)
            } else if ["false", "no"].iter().any(|word| word.starts_with(&text)) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// What a switch written, or compared, with anything else is refused with.
pub(crate) fn not_a_boolean(column: &str) -> DbError {
    DbError::BadData(format!("{column} must be true or false."))
}

fn is_switch(table: &PgTableDescriptor, column: &str) -> bool {
    find_column(table, column).is_some_and(|column| column.sql_type == "boolean")
}

/// Makes every switch of a write the boolean it is stored as (Node's `coerceBooleanColumns`). A
/// value no switch stores stays, for [`refuse_values_no_switch_stores`]; so does any other column.
pub(crate) fn make_switches_booleans(table: &PgTableDescriptor, data: &mut Map<String, Value>) {
    for (column, value) in data.iter_mut() {
        if value.is_boolean() || !is_switch(table, column) {
            continue;
        }
        if let Some(stored) = to_stored_boolean(Some(value)) {
            *value = Value::Bool(stored);
        }
    }
}

/// Refuses a write that gives a switch anything but true, false or no value (Node's
/// `refuseUnstorableBooleanValues`), once [`make_switches_booleans`] has read it.
pub(crate) fn refuse_values_no_switch_stores(
    table: &PgTableDescriptor,
    data: &Map<String, Value>,
) -> Result<(), DbError> {
    let refused = data.iter().find(|(column, value)| {
        !value.is_null() && !value.is_boolean() && is_switch(table, column)
    });
    match refused {
        Some((column, _)) => Err(not_a_boolean(column)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    #[test]
    fn a_stored_boolean_is_read_as_postgresql_reads_one() {
        for (value, expected) in [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (json!(1), Some(true)),
            (json!(0.0), Some(false)),
            (json!(2), None),
            (json!(" Yes\t"), Some(true)),
            (json!("t"), Some(true)),
            (json!("on"), Some(true)),
            (json!("1"), Some(true)),
            (json!("of"), Some(false)),
            (json!("OFF"), Some(false)),
            (json!("0"), Some(false)),
            (json!("n"), Some(false)),
            (json!("fal"), Some(false)),
            (json!("maybe"), None),
            (json!(" "), None),
            (json!("o"), None),
            (json!([true]), None),
        ] {
            assert_eq!(to_stored_boolean(Some(&value)), expected, "{value}");
        }
        assert_eq!(to_stored_boolean(None), None);
    }

    /// Only the switches change: a text column that holds "true" keeps its text, a JSON column its
    /// own values, and a field the table does not have is not looked at.
    #[test]
    fn a_write_holds_its_switches_as_booleans_and_nothing_else() -> Result<(), String> {
        let domain = find_table("Domain").ok_or("Domain")?;
        let written = |value: Value| -> Result<Map<String, Value>, String> {
            let mut data = Map::from_iter([("isVerified".to_string(), value)]);
            make_switches_booleans(domain, &mut data);
            refuse_values_no_switch_stores(domain, &data).map_err(|error| error.to_string())?;
            Ok(data)
        };
        for on in [
            json!("true"),
            json!("1"),
            json!("yes"),
            json!(" ON "),
            json!(1),
        ] {
            assert_eq!(written(on.clone())?["isVerified"], json!(true), "{on}");
        }
        for off in [json!("false"), json!("0"), json!("No"), json!(0)] {
            assert_eq!(written(off.clone())?["isVerified"], json!(false), "{off}");
        }
        assert_eq!(written(Value::Null)?["isVerified"], Value::Null);
        for refused in [
            json!("maybe"),
            json!(""),
            json!(2),
            json!([true]),
            json!({"_type": "Name", "value": "true"}),
        ] {
            assert_eq!(
                written(refused.clone()),
                Err("isVerified must be true or false.".to_string()),
                "{refused}"
            );
        }

        let incident = find_table("Incident").ok_or("Incident")?;
        let others = json!({
            "title": "true",
            "customFields": {"isVerified": "true"},
            "labels": [{"_id": "1", "isArchived": "true"}],
            "nowhere": "maybe",
        });
        let mut data = others.as_object().cloned().ok_or("an object")?;
        make_switches_booleans(incident, &mut data);
        refuse_values_no_switch_stores(incident, &data).map_err(|error| error.to_string())?;
        assert_eq!(Value::Object(data), others);
        Ok(())
    }
}
