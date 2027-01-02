//! What a rule says it matches, checked as the rule is saved, for every kind of rule there is.
//!
//! Node does it in the one place every write of a rule passes
//! (`DatabaseService.sanitizeCreateOrUpdate` of a `RuleBaseModel`). Conditions nothing can read
//! match nothing: a rule saved with them would page nobody, hide nothing and own nothing, and
//! nothing would say so. Before that, its conditions and its settings are settled with each other
//! ([`crate::rule_settings`]).

use crate::feed::is_uuid;
use crate::monitor_rules::slos::type_condition_problem;
use crate::rule_criteria::{self, operator};
use crate::{js, rule_patterns, rule_settings};
use async_trait::async_trait;
use ou_db_pg::metadata::find_column;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, PgHookRegistry, PgRow, UpdateBy,
    REMINDER_RULE_TABLES,
};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

/// The fields each kind of rule can match a record by (`RULE_CRITERIA_FIELDS_BY_MODEL`, which a
/// TypeScript test holds this list to). Were it ever unreadable, every rule with conditions
/// would be refused.
static FIELDS_BY_RULE: LazyLock<BTreeMap<&str, Vec<&str>>> = LazyLock::new(|| {
    serde_json::borrowed_from_str(include_str!("rule_criteria_fields_by_model.json"))
        .unwrap_or_default()
});

/// The conditions on who owns a record, which no column of the rule holds
/// (`RULE_CRITERIA_OWNER_FIELDS_BY_MODEL`).
const OWNER_FIELDS: [(&str, &str); 1] = [("AlertOnCallRule", "alertOwners")];

/// The patterns only ever read as a wildcard, or as the start of an SNMP object ID
/// (`WILDCARD_ONLY_PATTERN_FIELDS`): there is none that cannot run.
const READ_AS_WILDCARDS: [&str; 2] = ["hostnamePattern", "sysObjectIdPattern"];

/// The kinds of rule whose conditions are checked.
pub(crate) fn rule_tables() -> impl Iterator<Item = &'static str> {
    FIELDS_BY_RULE.keys().copied()
}

/// The settings of a rule of `table`: what it can match a record by, each in a column of its own.
pub(crate) fn fields_of(table: &PgTableDescriptor) -> &'static [&'static str] {
    FIELDS_BY_RULE
        .get(table.table_name)
        .map_or(&[], Vec::as_slice)
}

/// Registers the check for every kind of rule.
pub(crate) fn register_rule_criteria_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    rule_tables()
        .try_for_each(|table| registry.register_additional(table, Arc::new(RuleCriteriaHooks)))
}

#[derive(Debug, Clone, Copy)]
struct RuleCriteriaHooks;

#[async_trait]
impl ModelHooks for RuleCriteriaHooks {
    async fn check_create_before_references(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        rule_settings::settle_create(ctx, create_by).await
    }

    async fn check_update_before_references(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        rule_settings::settle_update(ctx, update_by).await
    }

    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        check(ctx.table, &create_by.data)
    }

    async fn on_before_update_unique_check(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check(ctx.table, &update_by.data)
    }
}

/// Refuses a rule whose conditions, or whose own patterns, can never match. What `written`
/// leaves out is not looked at.
pub(crate) fn check(table: &PgTableDescriptor, written: &PgRow) -> Result<(), DbError> {
    written
        .get("criteria")
        .filter(|criteria| !criteria.is_null())
        .and_then(|criteria| {
            rule_criteria::validation_error(criteria)
                .or_else(|| conditions_problem(table, criteria))
        })
        .or_else(|| pattern_problem(table, written))
        .map_or(Ok(()), |problem| Err(DbError::BadData(problem)))
}

/// What is wrong with well-formed conditions on a rule of `table`
/// (`validateRuleCriteriaForModel`): a field this kind of rule cannot match by, or one compared
/// in a way it cannot be.
fn conditions_problem(table: &PgTableDescriptor, criteria: &Value) -> Option<String> {
    let rule = table.table_name;
    let Some(fields) = FIELDS_BY_RULE.get(rule) else {
        return Some(format!(
            "Rule criteria fields are not registered for {rule}."
        ));
    };
    // Those that match by lists alone (`RelationOnlyRuleBaseModel`) say there whether they are on.
    if criteria.get("isEnabled").is_some() && !REMINDER_RULE_TABLES.contains(&rule) {
        return Some(
            "Rule criteria isEnabled is only supported for relation-only rules.".to_string(),
        );
    }
    criteria
        .get("filters")?
        .as_array()?
        .iter()
        .find_map(|condition| condition_problem(table, fields, condition))
}

fn condition_problem(
    table: &PgTableDescriptor,
    fields: &[&str],
    condition: &Value,
) -> Option<String> {
    let text = |key: &str| {
        condition
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let (field, compared) = (text("field"), text("operator"));
    let compares_ids = operator::RELATION.contains(&compared);
    let are_ids = condition
        .get("value")
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().all(|id| id.as_str().is_some_and(is_uuid)));
    let about = |what: &str| Some(format!("Rule criteria field \"{field}\" {what}"));

    if OWNER_FIELDS.contains(&(table.table_name, field)) {
        return if ![operator::HAS_ANY_OF, operator::HAS_NONE_OF].contains(&compared) {
            about("supports only the HasAnyOf and HasNoneOf operators.")
        } else if !are_ids {
            about("requires the IDs of people and teams.")
        } else {
            None
        };
    }
    if !fields.contains(&field) {
        return about(&format!("is not supported for {}.", table.table_name));
    }
    let holds = find_column(table, field).and_then(|column| column.column_type);
    let is_monitor_type = holds == Some("Monitor Type");
    if let Some(problem) = type_condition_problem(condition).filter(|_| is_monitor_type) {
        return Some(problem.to_string());
    }
    // An AI rule's lists of words, such as the checks of Data Security: the rule says itself which
    // words there are. One compared with a text would match every record.
    let holds_words = holds == Some("JSON");
    let is_list = holds_words
        || table
            .relations()
            .iter()
            .any(|list| list.property_name == field && list.relation_type == "many-to-many");
    match (is_list, compares_ids) {
        (false, true) => about("does not support relation operators."),
        (true, false) => about("requires a relation operator."),
        (true, true) if !are_ids && !holds_words => about("requires valid resource IDs."),
        _ => None,
    }
}

/// Why a pattern among the rule's own columns cannot run (`refuseRulePatternsThatCannotRun`).
/// One that is no regular expression at all is the rule's own to judge: some read a wildcard.
fn pattern_problem(table: &PgTableDescriptor, written: &PgRow) -> Option<String> {
    FIELDS_BY_RULE
        .get(table.table_name)?
        .iter()
        .filter(|field| is_pattern(field))
        .filter_map(|field| Some((find_column(table, field)?, written.get(*field)?.as_str()?)))
        .filter(|(column, pattern)| !js::trim(pattern).is_empty() && fits(column, pattern))
        .find_map(|(column, pattern)| {
            rule_patterns::cannot_run_message(column.title.unwrap_or(column.name), pattern)
        })
}

/// Whether `field` is read as a regular expression.
pub(crate) fn is_pattern(field: &str) -> bool {
    let name = field.to_ascii_lowercase();
    (name.contains("pattern") || name.contains("regex")) && !READ_AS_WILDCARDS.contains(&field)
}

/// Whether `column` can hold `text`. One that is too long is refused for that.
pub(crate) fn fits(column: &PgColumnDescriptor, text: &str) -> bool {
    column
        .length
        .and_then(|length| length.parse::<usize>().ok())
        .is_none_or(|length| js::length(text) <= length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;
    use serde_json::json;

    const AN_ID: &str = "11111111-1111-4111-8111-111111111111";

    /// What a rule of `table` that is written as `written` is refused with.
    fn refusal(table: &str, written: Value) -> Option<String> {
        let table = find_table(table)?;
        let written = written.as_object().cloned().unwrap_or_default();
        check(table, &written).err().map(|error| match error {
            DbError::BadData(message) => message,
            other => format!("{other:?}"),
        })
    }

    /// The refusal of a rule of `table` with one condition.
    fn of_condition(table: &str, field: &str, compared: &str, value: Value) -> Option<String> {
        let condition = json!({ "field": field, "operator": compared, "value": value });
        let criteria =
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [condition] });
        refusal(table, json!({ "criteria": criteria }))
    }

    #[test]
    fn every_rule_of_the_schema_has_its_fields() {
        let mut rules: Vec<&str> = ou_schema_ir::pg_tables()
            .iter()
            .filter(|table| {
                ["criteria", "emptiedLimits"]
                    .iter()
                    .all(|column| find_column(table, column).is_some())
            })
            .map(|table| table.table_name)
            .collect();
        let mut listed: Vec<&str> = rule_tables().collect();
        rules.sort_unstable();
        listed.sort_unstable();
        assert_eq!(listed, rules);
        for (rule, fields) in FIELDS_BY_RULE.iter() {
            for field in fields {
                let is_known = find_table(rule).is_some_and(|table| {
                    find_column(table, field).is_some()
                        || table.relations().iter().any(|list| {
                            list.property_name == *field && list.relation_type == "many-to-many"
                        })
                });
                assert!(is_known, "{rule}.{field}");
            }
        }
    }

    #[test]
    fn a_condition_is_refused_on_a_field_or_in_a_way_that_never_matches() {
        let rule = "AlertOnCallRule";
        for (field, compared, value, answer) in [
            ("monitors", "HasAnyOf", json!([AN_ID]), None),
            ("alertTitlePattern", "Contains", json!("disk"), None),
            ("alertOwners", "HasNoneOf", json!([AN_ID]), None),
            (
                "ownerUsers",
                "HasAnyOf",
                json!([AN_ID]),
                Some("Rule criteria field \"ownerUsers\" is not supported for AlertOnCallRule."),
            ),
            (
                "alertTitlePattern",
                "HasAnyOf",
                json!([AN_ID]),
                Some("Rule criteria field \"alertTitlePattern\" does not support relation operators."),
            ),
            (
                "monitors",
                "Equals",
                json!(AN_ID),
                Some("Rule criteria field \"monitors\" requires a relation operator."),
            ),
            (
                "monitors",
                "HasAllOf",
                json!([AN_ID, "disk"]),
                Some("Rule criteria field \"monitors\" requires valid resource IDs."),
            ),
            (
                "alertOwners",
                "HasAllOf",
                json!([AN_ID]),
                Some("Rule criteria field \"alertOwners\" supports only the HasAnyOf and HasNoneOf operators."),
            ),
            (
                "alertOwners",
                "HasAnyOf",
                json!(["ana"]),
                Some("Rule criteria field \"alertOwners\" requires the IDs of people and teams."),
            ),
        ] {
            assert_eq!(
                of_condition(rule, field, compared, value).as_deref(),
                answer,
                "{field} {compared}"
            );
        }
        // Who owns the record is asked of alert rules alone.
        assert_eq!(
            of_condition(
                "IncidentOnCallRule",
                "alertOwners",
                "HasAnyOf",
                json!([AN_ID])
            )
            .as_deref(),
            Some("Rule criteria field \"alertOwners\" is not supported for IncidentOnCallRule.")
        );
        // A monitor's type is picked from the list.
        for (compared, value, answer) in [
            ("Equals", "Website", None),
            (
                "Contains",
                "Web",
                Some("Monitor type criteria only support Equals and Does not equal operators."),
            ),
            (
                "NotEquals",
                "Fax",
                Some("Monitor type criteria require a valid monitor type."),
            ),
        ] {
            assert_eq!(
                of_condition("AlertGroupingRule", "monitorType", compared, json!(value)).as_deref(),
                answer,
                "{compared} {value}"
            );
        }
    }

    #[test]
    fn an_ai_rule_matches_by_lists_of_words() {
        let rule = "AutoRemediationRule";
        for (field, word) in [
            ("dataSecurityChecks", "public-read"),
            ("cloudSavingEnvironments", "NonProduction"),
        ] {
            for compared in ["HasAnyOf", "HasAllOf", "HasNoneOf"] {
                let refused = of_condition(rule, field, compared, json!([word]));
                assert_eq!(refused, None, "{field} {compared}");
            }
            for compared in ["Equals", "NotEquals", "MatchesPattern"] {
                assert_eq!(
                    of_condition(rule, field, compared, json!(word)),
                    Some(format!(
                        "Rule criteria field \"{field}\" requires a relation operator."
                    ))
                );
            }
        }
        // Its other lists hold records.
        let no_id = json!(["web"]);
        assert_eq!(
            of_condition(rule, "monitors", "HasAnyOf", no_id).as_deref(),
            Some("Rule criteria field \"monitors\" requires valid resource IDs.")
        );
    }

    #[test]
    fn only_a_rule_that_matches_by_lists_is_switched_by_its_conditions() {
        let switched = json!({ "criteria": {
            "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": false
        }});
        assert_eq!(refusal("AlertReminderRule", switched.clone()), None);
        assert_eq!(
            refusal("AlertOnCallRule", switched).as_deref(),
            Some("Rule criteria isEnabled is only supported for relation-only rules.")
        );
        // No conditions at all are the rule's own to judge.
        assert_eq!(
            refusal("AlertOnCallRule", json!({ "criteria": null })),
            None
        );
    }

    #[test]
    fn a_pattern_of_the_rules_own_that_cannot_run_is_refused_by_its_title() {
        let refused = refusal("AlertOnCallRule", json!({ "alertTitlePattern": "(a)\\1" }));
        assert!(
            refused
                .as_deref()
                .is_some_and(|message| message.contains("\"(a)\\1\" cannot run: it refers back")),
            "{refused:?}"
        );
        for pattern in ["disk .* full", "  ", "[unclosed", &"(a)\\1".repeat(200)] {
            assert_eq!(
                refusal("AlertOnCallRule", json!({ "alertTitlePattern": pattern })),
                None,
                "{pattern}"
            );
        }
    }
}
