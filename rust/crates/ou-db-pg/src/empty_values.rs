//! What nothing (`null`) means in a write: no records in a list of records, and the default in a
//! setting that always has a value.

use crate::metadata::{find_column, find_relation};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};

/// Whether `column` always has a value, and gets its default when it is given none.
pub(crate) fn falls_back_to_its_default(column: &PgColumnDescriptor) -> bool {
    !column.nullable && column.default_value.is_some()
}

/// The default of `column`, and `None` for one worked out as it is written, such as the time of
/// the write: the database fills that in.
fn default_of(column: &PgColumnDescriptor) -> Option<Value> {
    let text = column.default_value?;
    match column.sql_type {
        "boolean" => text.parse().ok().map(Value::Bool),
        "integer" | "int4" | "smallint" | "bigint" => text.parse::<i64>().ok().map(Value::from),
        "decimal" | "numeric" => text.parse::<f64>().ok().map(Value::from),
        "jsonb" => serde_json::from_str(text).ok(),
        "varchar" | "text" => Some(Value::String(text.to_string())),
        _ => None,
    }
}

/// Reads a list of records sent as nothing as an empty one, so that every check and hook sees what
/// is written. One that a create must name stays as it is: nothing does not name it.
pub(crate) fn read_empty_lists(table: &PgTableDescriptor, data: &mut Map<String, Value>) {
    for (name, value) in data.iter_mut().filter(|(_, value)| value.is_null()) {
        if find_relation(table, name)
            .is_some_and(|relation| relation.relation_type == "many-to-many" && !relation.required)
        {
            *value = Value::Array(Vec::new());
        }
    }
}

/// Reads a setting that an update sends as nothing as its default. The hooks come first: some
/// have their own words for such a setting. A create leaves it out (`check_required_fields`).
pub(crate) fn read_emptied_settings(table: &PgTableDescriptor, data: &mut Map<String, Value>) {
    for (name, value) in data.iter_mut().filter(|(_, value)| value.is_null()) {
        if let Some(default) = find_column(table, name)
            .filter(|column| falls_back_to_its_default(column))
            .and_then(default_of)
        {
            *value = default;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use serde_json::json;

    /// `sent` to `table` as `reads` leaves it.
    fn read(
        reads: fn(&PgTableDescriptor, &mut Map<String, Value>),
        table: &str,
        sent: &Value,
    ) -> Result<Value, String> {
        let table = find_table(table).ok_or_else(|| format!("no {table}"))?;
        let mut data = sent.as_object().cloned().ok_or("an object")?;
        reads(table, &mut data);
        Ok(Value::Object(data))
    }

    #[test]
    fn a_list_sent_as_nothing_is_empty() -> Result<(), String> {
        let sent = json!({ "labels": null, "monitors": null, "isVisibleOnStatusPage": null });
        let kept = json!({ "labels": [], "monitors": [], "isVisibleOnStatusPage": null });
        assert_eq!(read(read_empty_lists, "Incident", &sent)?, kept);
        let must_be_named = json!({ "childDeviceLabels": null, "parentDeviceLabels": null });
        assert_eq!(
            read(read_empty_lists, "NetworkDeviceLinkRule", &must_be_named)?,
            must_be_named
        );
        Ok(())
    }

    #[test]
    fn a_setting_sent_as_nothing_is_its_default() -> Result<(), String> {
        for (table, sent, kept) in [
            (
                "AlertIncidentRule",
                json!({ "declareAfterInMinutes": null }),
                json!({ "declareAfterInMinutes": 0 }),
            ),
            (
                "ScheduledMaintenanceTemplate",
                json!({ "timezone": null }),
                json!({ "timezone": "UTC" }),
            ),
            (
                "IncomingCallPolicy",
                json!({ "isEnabled": null, "name": null }),
                json!({ "isEnabled": true, "name": null }),
            ),
            // Forever, which is not the default.
            (
                "GlobalConfig",
                json!({ "notificationLogRetentionInDays": null }),
                json!({ "notificationLogRetentionInDays": null }),
            ),
            // Worked out as it is written.
            (
                "Incident",
                json!({ "declaredAt": null }),
                json!({ "declaredAt": null }),
            ),
        ] {
            assert_eq!(read(read_emptied_settings, table, &sent)?, kept, "{table}");
        }
        Ok(())
    }

    /// Every default is read as a value of its column, but for those worked out at the write.
    #[test]
    fn every_default_is_a_value_of_its_column() {
        let mut worked_out = Vec::new();
        let mut read = 0;
        for table in ou_schema_ir::pg_tables() {
            for column in table.columns() {
                if !falls_back_to_its_default(column) {
                    continue;
                }
                match default_of(column) {
                    Some(_) => read += 1,
                    None => worked_out.push((table.table_name, column.name, column.default_value)),
                }
            }
        }
        assert!(read > 1_200, "{read}");
        assert!(
            worked_out.iter().all(|(_, _, text)| *text == Some("<fn>")),
            "{worked_out:?}"
        );
    }
}
