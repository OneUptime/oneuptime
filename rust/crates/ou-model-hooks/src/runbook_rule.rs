//! The hooks of a runbook rule (`RunbookRuleService`). One table holds the incident, alert and
//! scheduled maintenance rules, told apart by what triggers them, and each can match only on
//! its own trigger's criteria: a condition on alert severities can never be true of an
//! incident. Such a rule is refused instead of being saved as one that silently never runs.
//!
//! A rule starts its runbooks with nobody there, so whoever writes it names none that a block
//! keeps them from running ([`crate::runbook_access`]).

use crate::feed::columns;
use crate::runbook_access::{check_runbooks_of_changed_rules, check_runbooks_of_new_rule};
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use serde_json::Value;

/// What triggers a runbook rule (`RunbookRuleTriggerEntity`).
const TRIGGERS: [&str; 3] = ["Incident", "Alert", "ScheduledMaintenance"];

/// The criteria runbook rules match on, in the order they are offered
/// (`RUNBOOK_RULE_CRITERIA_FIELDS`). All but the two severities are every rule's.
const CRITERIA: [&str; 9] = [
    "monitors",
    "incidentSeverities",
    "labels",
    "monitorLabels",
    "titlePattern",
    "descriptionPattern",
    "monitorNamePattern",
    "monitorDescriptionPattern",
    "alertSeverities",
];

/// The criteria that belong to one trigger, with what a refusal calls them and the rules they
/// are for.
const CRITERIA_OF_A_TRIGGER: [(&str, &str, &str, &str); 2] = [
    (
        "incidentSeverities",
        "Incident",
        "Incident Severities",
        "incident runbook rules",
    ),
    (
        "alertSeverities",
        "Alert",
        "Alert Severities",
        "alert runbook rules",
    ),
];

/// The fields a rule's conditions (`criteria`) compare; those of malformed conditions are left
/// to the check every rule's conditions get.
fn fields_compared(criteria: Option<&Value>) -> impl Iterator<Item = &str> {
    criteria
        .and_then(|criteria| criteria.get("filters"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|filter| filter.get("field")?.as_str())
}

/// Whether a criteria column of `data` holds values.
fn has_values(data: &PgRow, column: &str) -> bool {
    data.get(column)
        .and_then(Value::as_array)
        .is_some_and(|values| !values.is_empty())
}

/// Refuses conditions a rule of `trigger` can never meet (`getRunbookRuleCriteriaProblem`).
fn assert_criteria_fit_trigger(trigger: Option<&Value>, data: &PgRow) -> Result<(), DbError> {
    let Some(trigger) = trigger
        .and_then(Value::as_str)
        .filter(|trigger| TRIGGERS.contains(trigger))
    else {
        return Err(DbError::BadData(format!(
            "Trigger Entity Type must be one of {}.",
            TRIGGERS.join(", ")
        )));
    };
    let used = fields_compared(data.get("criteria")).chain(
        CRITERIA
            .into_iter()
            .filter(|column| has_values(data, column)),
    );
    for field in used {
        let foreign = CRITERIA_OF_A_TRIGGER
            .iter()
            .find(|(column, owner, ..)| *column == field && *owner != trigger);
        if let Some((_, _, title, rules)) = foreign {
            return Err(DbError::BadData(format!(
                "{title} can only be used by {rules}."
            )));
        }
    }
    Ok(())
}

/// The hooks of `RunbookRule`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunbookRuleHooks;

#[async_trait]
impl ModelHooks for RunbookRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_criteria_fit_trigger(create_by.data.get("triggerEntityType"), &create_by.data)?;
        check_runbooks_of_new_rule(ctx, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    /// The trigger cannot change once a rule is made, so an edit of its criteria is judged
    /// against the trigger of every rule it writes.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_runbooks_of_changed_rules(ctx, &mut update_by).await?;
        let data = &update_by.data;
        let changes_criteria = data.get("criteria").is_some_and(|value| !value.is_null())
            || CRITERIA.iter().any(|column| has_values(data, column));
        if !changes_criteria {
            return Ok(OnUpdate::new(update_by));
        }
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&["_id", "triggerEntityType"]),
            )
            .await?;
        for rule in rules {
            assert_criteria_fit_trigger(rule.get("triggerEntityType"), &update_by.data)?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn check(trigger: &str, data: Value) -> Result<(), DbError> {
        assert_criteria_fit_trigger(
            Some(&json!(trigger)),
            &data.as_object().cloned().unwrap_or_default(),
        )
    }

    #[test]
    fn a_rule_matches_on_its_own_triggers_criteria_only() {
        let severity = json!([{ "_id": "s" }]);
        let condition = |field: &str| json!({ "criteria": { "filters": [{ "field": field, "operator": "HasAnyOf", "value": ["s"] }] } });
        assert_eq!(
            check("Incident", json!({ "incidentSeverities": severity })),
            Ok(())
        );
        assert_eq!(check("Alert", condition("alertSeverities")), Ok(()));
        assert_eq!(
            check("ScheduledMaintenance", condition("monitorLabels")),
            Ok(())
        );
        // A criterion no runbook rule knows is the shared check's to refuse.
        assert_eq!(check("Incident", condition("colour")), Ok(()));
        let refused = |words: &str| Err(DbError::BadData(words.to_string()));
        assert_eq!(
            check("Incident", condition("alertSeverities")),
            refused("Alert Severities can only be used by alert runbook rules.")
        );
        for data in [
            json!({ "incidentSeverities": severity }),
            condition("incidentSeverities"),
        ] {
            assert_eq!(
                check("ScheduledMaintenance", data),
                refused("Incident Severities can only be used by incident runbook rules.")
            );
        }
        assert_eq!(check("Incident", json!({ "alertSeverities": [] })), Ok(()));
        assert_eq!(
            check("Monitor", json!({})),
            refused("Trigger Entity Type must be one of Incident, Alert, ScheduledMaintenance.")
        );
    }
}
