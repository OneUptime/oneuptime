//! The people, teams and on-call policies that the conditions of a workspace rule name by their
//! ids are the project's own (Node's `NotificationRuleConditionIds`): a rule with a mistyped one
//! posts nothing, and nothing says so. Those a rule named before stay as it is changed, found or
//! not: somebody who left the project since, a policy archived since.

use crate::{js, project_records};
use ou_db_pg::{DbError, PgService, EXAMPLE_UUID};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

const POLICY_CONDITION: &str = "On-Call Policy";

/// The conditions on who owns a record, which name people and teams in one list.
const OWNER_CONDITIONS: [&str; 8] = [
    "Incident Owner",
    "Alert Owner",
    "Incident Episode Owner",
    "Alert Episode Owner",
    "Scheduled Maintenance Owner",
    "Monitor Owner",
    "On-Call Policy Owner",
    "SLO Owner",
];

/// What a condition that names records by their ids is on, if `condition` is one.
fn names_records_of(condition: &Value) -> Option<&'static str> {
    let checked = condition.get("checkOn")?.as_str()?;
    std::iter::once(POLICY_CONDITION)
        .chain(OWNER_CONDITIONS)
        .find(|name| *name == checked)
}

/// What a condition is compared with: nothing where nothing is picked.
fn values_of(condition: &Value) -> &[Value] {
    match condition.get("value") {
        None | Some(Value::Null) => &[],
        Some(Value::String(text)) if text.is_empty() => &[],
        Some(Value::Array(values)) => values,
        Some(value) => std::slice::from_ref(value),
    }
}

/// An id as the database writes it, of any text PostgreSQL reads as one (`toCanonicalId`).
fn canonical_id(value: &Value) -> Option<String> {
    let text = js::trim(value.as_str()?);
    let braced = text.strip_prefix('{').and_then(|id| id.strip_suffix('}'));
    let digits = braced.unwrap_or(text).replace('-', "");
    let id = Uuid::parse_str(&digits).ok()?;
    Some(id.to_string())
}

/// The conditions of a rule that name records by their ids, each with what it is on.
fn naming_records(filters: Option<&Value>) -> impl Iterator<Item = (&'static str, &Value)> {
    let conditions = filters.and_then(Value::as_array).into_iter().flatten();
    conditions.filter_map(|condition| Some((names_records_of(condition)?, condition)))
}

/// Whether one of a rule's conditions names records by their ids.
pub(crate) fn names_records(filters: Option<&Value>) -> bool {
    naming_records(filters).next().is_some()
}

/// Refuses a rule's conditions, `filters`, that name what is no id, or a record that is not the
/// project's and that `stored`, the conditions before the write, did not name either. Ids are
/// written back as the database writes them, which is what a record's owners are compared with.
pub(crate) async fn check_records_named(
    service: &PgService,
    project_id: &str,
    filters: &mut Value,
    stored: Option<&Value>,
) -> Result<(), DbError> {
    let kept: HashSet<String> = naming_records(stored)
        .flat_map(|(_, condition)| values_of(condition))
        .filter_map(canonical_id)
        .collect();
    let mut added: Vec<(&'static str, String)> = Vec::new();
    for condition in filters.as_array_mut().into_iter().flatten() {
        let Some(name) = names_records_of(condition) else {
            continue;
        };
        let ids: Vec<String> = values_of(condition)
            .iter()
            .map(|value| canonical_id(value).ok_or_else(|| no_id(name, value)))
            .collect::<Result<_, _>>()?;
        let new = ids.iter().filter(|id| !kept.contains(*id));
        added.extend(new.map(|id| (name, id.clone())));
        match condition.get_mut("value") {
            Some(Value::Array(values)) => *values = ids.into_iter().map(Value::from).collect(),
            Some(value) => {
                if let Some(id) = ids.into_iter().next() {
                    *value = Value::from(id);
                }
            }
            None => {}
        }
    }

    let (policies, owners): (Vec<_>, Vec<_>) = added
        .into_iter()
        .partition(|(name, _)| *name == POLICY_CONDITION);
    let ids_of = |named: &[(&str, String)]| -> Vec<String> {
        named.iter().map(|(_, id)| id.clone()).collect()
    };
    let found = project_records::records_in_use(
        service,
        project_id,
        "OnCallDutyPolicy",
        &ids_of(&policies),
    )
    .await?;
    if let Some((name, id)) = policies.iter().find(|(_, id)| !found.contains(id)) {
        return Err(DbError::BadData(format!(
            "The \"{name}\" condition names an on-call policy that is not in this project, or is archived: {id}. Pick one of the project's on-call policies."
        )));
    }
    let found = project_records::owners(service, project_id, &ids_of(&owners)).await?;
    if let Some((name, id)) = owners.iter().find(|(_, id)| !found.contains(id)) {
        return Err(DbError::BadData(format!(
            "The \"{name}\" condition names a person or team that is not in this project: {id}. Pick people and teams of the project."
        )));
    }
    Ok(())
}

fn no_id(condition: &str, value: &Value) -> DbError {
    let text = value.to_string();
    let shown = js::slice(&text, 80);
    let more = if shown.len() < text.len() { "..." } else { "" };
    DbError::BadData(format!(
        "Invalid ID in the \"{condition}\" condition: {shown}{more}. An ID is a UUID, such as \"{EXAMPLE_UUID}\"."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_id_is_read_in_every_form_the_database_reads() {
        let id = "5f0a1b2c-3d4e-4f60-8a7b-9c0d1e2f3a4b";
        for written in [
            id.to_string(),
            format!(" {} ", id.to_uppercase()),
            format!("{{{id}}}"),
            id.replace('-', ""),
            format!("{{{}}}", id.replace('-', "")),
        ] {
            assert_eq!(canonical_id(&json!(written)).as_deref(), Some(id));
        }
        for none in [
            json!("Ada"),
            json!(42),
            json!({"_type": "ObjectID"}),
            json!(" "),
            json!(&id[..20]),
        ] {
            assert_eq!(canonical_id(&none), None, "{none}");
        }
    }

    #[test]
    fn a_condition_on_owners_or_a_policy_names_records() {
        let on = |checked: &str| json!([{"checkOn": checked, "value": []}]);
        for checked in ["On-Call Policy", "SLO Owner", "Incident Episode Owner"] {
            assert!(names_records(Some(&on(checked))), "{checked}");
        }
        for none in [
            on("Incident Title"),
            on("Incident Labels"),
            json!([null, 42, "x", [{"checkOn": "SLO Owner"}]]),
            json!({"checkOn": "SLO Owner"}),
            json!("filters"),
        ] {
            assert!(!names_records(Some(&none)), "{none}");
        }
        assert!(!names_records(None));
    }
}
