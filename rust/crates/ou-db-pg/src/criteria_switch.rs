//! Whether a reminder rule is on, as its table holds it.
//!
//! A rule with conditions says it inside them (`criteria.isEnabled`), and a trigger of its table
//! keeps `isEnabled` to that: empty while the rule is on, false while it is off
//! (`set_relation_only_rule_criteria_shadow_1792500000000`). A server from before conditions,
//! which runs the rules whose `isEnabled` is true, would run this one on every record. Only the
//! statements know of it: what is read, asked for, written and compared around them is a plain
//! true or false, as in Node's `DatabaseService`.

use crate::query::written_boolean;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The tables of such rules (Node's `RelationOnlyRuleBaseModel`).
pub const REMINDER_RULE_TABLES: [&str; 3] = [
    "AlertReminderRule",
    "IncidentReminderRule",
    "ScheduledMaintenanceReminderRule",
];

/// Whether the reminder rule in the row `alias` is on, as SQL
/// (`QueryHelper.booleanForCriteriaBackedRule`).
pub fn reminder_rule_is_on_sql(alias: &str) -> String {
    format!(
        r#"CASE WHEN {alias}."criteria" IS NULL THEN COALESCE({alias}."isEnabled", FALSE) ELSE {alias}."isEnabled" IS NULL END"#
    )
}

/// What `col_name` is read as, where that is not what is stored in it.
pub(crate) fn read_sql(table_name: &str, col_name: &str, alias: &str) -> Option<String> {
    (col_name == "isEnabled" && REMINDER_RULE_TABLES.contains(&table_name))
        .then(|| reminder_rule_is_on_sql(alias))
}

/// What an update of `patch` sets by SQL, where that is more than `row_sql`: a switch that comes
/// without conditions is written into those each row has, where the trigger reads it.
pub(crate) fn with_switch_in_criteria(
    table_name: &str,
    patch: &Map<String, Value>,
    row_sql: &BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    if !REMINDER_RULE_TABLES.contains(&table_name) || patch.contains_key("criteria") {
        return None;
    }
    let is_on = written_boolean(patch.get("isEnabled")?)?;
    let mut row_sql = row_sql.clone();
    row_sql.insert(
        "criteria".to_string(),
        format!(
            r#"CASE WHEN jsonb_typeof("criteria") = 'object' THEN jsonb_set("criteria", '{{isEnabled}}', '{is_on}') ELSE "criteria" END"#
        ),
    );
    Some(row_sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::query::{compile_update, ScopedQueryBranch};
    use crate::InteractionProps;
    use serde_json::json;

    /// Other rules store `isEnabled` as it is sent, and nothing writes their conditions beside it.
    #[test]
    fn only_a_reminder_rule_keeps_its_switch_in_its_conditions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (rule, is_kept_there) in [
            ("IncidentReminderRule", true),
            ("AlertReminderRule", true),
            ("ScheduledMaintenanceReminderRule", true),
            ("IncidentOnCallRule", false),
        ] {
            let object = |value: Value| value.as_object().cloned().unwrap_or_default();
            let on = ScopedQueryBranch {
                query: object(json!({ "isEnabled": true })),
                scope_predicates: Vec::new(),
            };
            let update = |data: Value| {
                compile_update(
                    find_table(rule).ok_or_else(|| crate::DbError::BadData(rule.to_string()))?,
                    std::slice::from_ref(&on),
                    &object(data),
                    &InteractionProps::root(),
                )
            };
            let switch = update(json!({ "isEnabled": false }))?.sql;
            assert_eq!(switch.contains("jsonb_set"), is_kept_there, "{switch}");
            assert_eq!(switch.contains("CASE WHEN t0."), is_kept_there, "{switch}");
            for other in [
                json!({ "name": "Hourly" }),
                json!({ "isEnabled": false, "criteria": { "isEnabled": false } }),
            ] {
                let other = update(other)?.sql;
                assert!(!other.contains("jsonb_set"), "{other}");
            }
        }
        Ok(())
    }
}
