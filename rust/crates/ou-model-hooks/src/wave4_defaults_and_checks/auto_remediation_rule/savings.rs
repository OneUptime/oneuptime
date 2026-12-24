//! An AI rule for savings (`Types/Cloud/CloudSavingsAi.ts`): whether OneUptime AI leaves, proposes
//! or makes the changes that would save money on a cloud, up to a monthly limit. It never changes
//! production, or a resource whose environment is not known, without a person.

use super::{conditions, given, refused, AI_CONTEXT};
use crate::js;
use crate::rule_criteria::operator;
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Value};

/// The `triggerEntityType` of these rules.
pub(super) const SIGNAL: &str = "CloudSaving";

const AUTONOMY: &str = "cloudSavingAutonomy";
const MONTHLY_LIMIT: &str = "cloudSavingMonthlyLimit";
const ENVIRONMENTS: &str = "cloudSavingEnvironments";

const SUGGEST: &str = "Suggest";
const WITHOUT_ASKING: &str = "WithoutAsking";
const AUTONOMIES: [&str; 3] = ["Off", SUGGEST, WITHOUT_ASKING];

const NON_PRODUCTION: &str = "NonProduction";

/// The limit a rule that names none gets, in the saving's currency.
const DEFAULT_MONTHLY_LIMIT: u32 = 500;
const HIGHEST_MONTHLY_LIMIT: f64 = 10_000_000.0;

/// The most values one condition may hold.
const MOST_VALUES: usize = 20;

/// What such a rule matches on: each a column of its own, and a field of its conditions.
const LISTS: [(&str, &[&str]); 3] = [
    (
        "cloudSavingActionGroups",
        &["Stop", "ChangeVolumeType", "Resize", "DeleteVolume"],
    ),
    (ENVIRONMENTS, &["Production", NON_PRODUCTION, "Unknown"]),
    ("cloudSavingProviders", &["aws", "gcp", "azure"]),
];

const COLUMNS: [&str; 5] = [
    AUTONOMY,
    MONTHLY_LIMIT,
    "cloudSavingActionGroups",
    ENVIRONMENTS,
    "cloudSavingProviders",
];

/// What an update is judged with, of what the rule holds: its columns and its conditions.
pub(super) const HELD_COLUMNS: [&str; 6] = [
    "criteria",
    AUTONOMY,
    MONTHLY_LIMIT,
    "cloudSavingActionGroups",
    ENVIRONMENTS,
    "cloudSavingProviders",
];

/// Whether an update writes what such a rule does or matches (`doesUpdateChangeCloudSavingRule`).
pub(super) fn is_written(written: &PgRow) -> bool {
    COLUMNS.iter().any(|column| written.contains_key(*column))
}

/// Refuses these columns on another signal's rule, where they would mean nothing.
pub(super) fn check_says_nothing(written: &PgRow) -> Result<(), DbError> {
    let says_something = |column: &&str| {
        let is_empty = |value: &Value| value.as_array().is_some_and(Vec::is_empty);
        given(written, column).is_some_and(|value| !is_empty(value))
    };
    if COLUMNS.iter().any(says_something) {
        return Err(refused(
            "The Cloud Saving settings can only be used by AI rules for savings.",
        ));
    }
    Ok(())
}

/// Refuses notes on such a rule: OneUptime AI works a saving out without asking a model, so
/// nothing would read them.
pub(super) fn check_has_no_notes(written: &PgRow) -> Result<(), DbError> {
    let notes = given(written, AI_CONTEXT).and_then(Value::as_str);
    if notes.is_some_and(|notes| !js::trim(notes).is_empty()) {
        return Err(refused(
            "An AI rule for savings cannot have an AI context: OneUptime AI asks no model about a saving, so nothing would read it.",
        ));
    }
    Ok(())
}

/// What a new rule does: it proposes, up to the limit its form starts from, unless it says else.
pub(super) fn prepare_new(data: &mut PgRow) -> Result<(), DbError> {
    if given(data, AUTONOMY).is_none() {
        data.insert(AUTONOMY.to_string(), json!(SUGGEST));
    }
    if given(data, MONTHLY_LIMIT).is_none_or(|limit| limit == "") {
        data.insert(MONTHLY_LIMIT.to_string(), json!(DEFAULT_MONTHLY_LIMIT));
    }
    check(data)
}

/// Refuses a rule that says what it cannot (`getCloudSavingsAiRuleProblem`).
pub(super) fn check(values: &PgRow) -> Result<(), DbError> {
    let autonomy = given(values, AUTONOMY);
    let known = |autonomy: &Value| autonomy.as_str().is_some_and(|a| AUTONOMIES.contains(&a));
    if autonomy.is_some_and(|autonomy| !known(autonomy)) {
        return Err(refused(format!(
            "Cloud Saving: Autonomy must be one of {}.",
            AUTONOMIES.join(", ")
        )));
    }
    for (column, names) in LISTS {
        if given(values, column).is_some_and(|list| !holds_only(list, names)) {
            return Err(not_a_list_of(column, names));
        }
    }
    check_conditions(values)?;
    let limit = given(values, MONTHLY_LIMIT).filter(|limit| *limit != "");
    let limit = limit.map_or(0.0, js::to_number);
    if !(0.0..=HIGHEST_MONTHLY_LIMIT).contains(&limit) {
        return Err(refused(format!(
            "Cloud Saving: Monthly Limit must be a number from 0 to {HIGHEST_MONTHLY_LIMIT}."
        )));
    }
    if autonomy.is_some_and(|autonomy| autonomy == WITHOUT_ASKING) && !covers_non_production(values)
    {
        return Err(refused(
            "A rule that acts without asking must cover non-production resources: OneUptime AI never changes production, or a resource whose environment is not known, without a person.",
        ));
    }
    Ok(())
}

fn holds_only(list: &Value, names: &[&str]) -> bool {
    list.as_array().is_some_and(|list| {
        let is_name = |value: &Value| value.as_str().is_some_and(|value| names.contains(&value));
        list.len() <= MOST_VALUES && list.iter().all(is_name)
    })
}

fn not_a_list_of(column: &str, names: &[&str]) -> DbError {
    refused(format!(
        "{} must be a list of: {}.",
        conditions::title(column),
        names.join(", ")
    ))
}

/// A condition on one of the fields names what its column would hold.
fn check_conditions(values: &PgRow) -> Result<(), DbError> {
    for filter in conditions::filters(values).into_iter().flatten() {
        let field = filter.get("field").and_then(Value::as_str);
        let Some((column, names)) = LISTS.iter().find(|(column, _)| Some(*column) == field) else {
            continue;
        };
        let compares = filter.get("operator").and_then(Value::as_str);
        let compares_lists = compares.is_some_and(|by| operator::RELATION.contains(&by));
        let value = filter.get("value").unwrap_or(&Value::Null);
        let names_some = value.as_array().is_some_and(|list| !list.is_empty());
        if !compares_lists || !names_some || !holds_only(value, names) {
            return Err(not_a_list_of(column, names));
        }
    }
    Ok(())
}

/// The names a list holds, each a text or a record (`readList`).
fn names_in(list: Option<&Value>) -> Vec<String> {
    let listed = list.and_then(Value::as_array).into_iter().flatten();
    let names = listed.map(|name| {
        let mut ids = ["_id", "id"].iter().filter_map(|key| name.get(*key));
        let held = ids.find(|id| !id.is_null()).unwrap_or(name);
        held.as_str().map(js::trim).unwrap_or_default().to_string()
    });
    names.filter(|name| !name.is_empty()).collect()
}

/// Whether a rule can cover a non-production resource, the only kind OneUptime AI changes without
/// asking (`canCoverNonProduction`): by its conditions when it has them, else by its column.
fn covers_non_production(values: &PgRow) -> bool {
    let Some(filters) = conditions::filters(values) else {
        let environments = names_in(values.get(ENVIRONMENTS));
        return environments.is_empty() || environments.iter().any(|name| name == NON_PRODUCTION);
    };
    let text = |of: &Value, key: &str| of.get(key).and_then(Value::as_str).map(String::from);
    let combined_by = values
        .get("criteria")
        .and_then(|c| text(c, "filterCondition"));
    if combined_by.as_deref() == Some("Any") {
        return true;
    }
    let on_environment = |filter: &&Value| text(filter, "field").as_deref() == Some(ENVIRONMENTS);
    filters.iter().filter(on_environment).all(|filter| {
        let environments = names_in(filter.get("value"));
        let named = environments.iter().any(|name| name == NON_PRODUCTION);
        match text(filter, "operator").as_deref() {
            Some(operator::HAS_NONE_OF) => !named,
            // A resource is in one environment: all of several is none.
            Some(operator::HAS_ALL_OF) => named && environments.len() == 1,
            _ => named,
        }
    })
}
