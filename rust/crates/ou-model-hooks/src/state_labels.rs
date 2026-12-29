//! The alerts and incidents a state of a project's own is offered on: those that carry one of the
//! labels it is only for, or all of them while it has none (`onlyForLabels`). The steps of a
//! certificate's renewal are no choice on a full disk.
//!
//! It limits what a person is offered, as the Dashboard reads it too (`Common/Utils/StateLabels`),
//! and no write: a monitor, a workflow or an API key moves a record into any state of its project,
//! and a record keeps the state it is in whatever its labels are by then. The states OneUptime
//! moves records into by itself - created, acknowledged and resolved - are offered on all of them,
//! so a signed-in write that would give one of those labels is refused, with why.

use crate::js;
use ou_db_pg::workspace_messaging::WorkspaceRecord;
use ou_db_pg::{
    find_table, relation_id, CreateBy, DbError, HookContext, InteractionProps, PgRow, PgService,
    UpdateBy,
};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The labels a state is only for.
const ONLY_FOR_LABELS: &str = "onlyForLabels";

/// What marks the states OneUptime moves records into by itself.
const BUILT_IN_FLAGS: [&str; 3] = ["isCreatedState", "isAcknowledgedState", "isResolvedState"];

/// The ids `row` names in the list `column`, in lower case.
fn ids_in(row: &PgRow, column: &str) -> BTreeSet<String> {
    let entries = row.get(column).and_then(Value::as_array);
    let ids = entries.into_iter().flatten().filter_map(relation_id::read);
    ids.map(|id| id.to_lowercase()).collect()
}

fn is_built_in(state: &PgRow) -> bool {
    BUILT_IN_FLAGS
        .iter()
        .any(|flag| state.get(*flag) == Some(&Value::Bool(true)))
}

/// Whether a record with the labels `label_ids`, in lower case, is offered `state`: a row with its
/// flags and its labels.
fn is_offered_on(state: &PgRow, label_ids: &BTreeSet<String>) -> bool {
    let only_for = ids_in(state, ONLY_FOR_LABELS);
    is_built_in(state) || only_for.is_empty() || !only_for.is_disjoint(label_ids)
}

/// The states of its project that `record` is not offered, by id in lower case: none for a kind of
/// record whose states are all for every one of them.
///
/// # Errors
///
/// When the states or the record's labels cannot be read.
pub async fn states_not_offered(
    service: &PgService,
    record: &WorkspaceRecord,
) -> Result<BTreeSet<String>, DbError> {
    let states = crate::state_changes::state_tables(record.event_type)
        .and_then(|(states, _)| find_table(states))
        .filter(|states| {
            let mut relations = states.relations().iter();
            relations.any(|relation| relation.property_name == ONLY_FOR_LABELS)
        });
    let records = record.event_type.table().and_then(find_table);
    let (Some(states), Some(records)) = (states, records) else {
        return Ok(BTreeSet::new());
    };
    let mut select = Map::from_iter([
        ("_id".to_string(), json!(true)),
        (ONLY_FOR_LABELS.to_string(), json!({"_id": true})),
    ]);
    select.extend(BUILT_IN_FLAGS.map(|flag| (flag.to_string(), json!(true))));
    let root = InteractionProps::root();
    let in_project = ("projectId".to_string(), json!(record.project_id));
    let limited: Vec<PgRow> = service
        .find_by(
            states,
            Map::from_iter([in_project.clone()]),
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &root,
            false,
        )
        .await?
        .rows
        .into_iter()
        .filter(|state| !is_offered_on(state, &BTreeSet::new()))
        .collect();
    if limited.is_empty() {
        return Ok(BTreeSet::new());
    }
    let labels = service
        .find_by(
            records,
            Map::from_iter([("_id".to_string(), json!(record.id)), in_project]),
            Some(&Map::from_iter([(
                "labels".to_string(),
                json!({"_id": true}),
            )])),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?;
    let labels = labels
        .rows
        .first()
        .map(|record| ids_in(record, "labels"))
        .unwrap_or_default();
    let not_offered = limited
        .iter()
        .filter(|state| !is_offered_on(state, &labels));
    Ok(not_offered
        .filter_map(|state| relation_id::read(state.get("_id")?))
        .map(|id| id.to_lowercase())
        .collect())
}

/// How a refusal speaks of the records a list's states are for.
fn records_word(table_name: &str) -> &'static str {
    match table_name {
        "IncidentState" => "incident",
        _ => "alert",
    }
}

/// Why a state OneUptime moves records into has no labels of its own.
fn refusal(table_name: &str, name: Option<&str>) -> DbError {
    let name = name.map(js::trim).filter(|name| !name.is_empty());
    let subject = name.map_or_else(|| "This state".to_string(), |name| format!("\"{name}\""));
    let record = records_word(table_name);
    DbError::BadData(format!(
        "{subject} is offered on every {record}, because OneUptime moves {record}s into it by itself. Only a state of your own can be for some labels alone: leave {ONLY_FOR_LABELS} empty here."
    ))
}

fn name_of(row: &PgRow) -> Option<&str> {
    row.get("name").and_then(Value::as_str)
}

/// Whether a write by `props` gives a state labels, and is not OneUptime's own.
fn gives_labels(props: &InteractionProps, data: &PgRow) -> bool {
    !props.is_root && !ids_in(data, ONLY_FOR_LABELS).is_empty()
}

/// Refuses a new created, acknowledged or resolved state that is only for some labels.
///
/// # Errors
///
/// The refusal.
pub fn before_create(table_name: &str, create_by: &CreateBy) -> Result<(), DbError> {
    let CreateBy { data, props, .. } = create_by;
    if gives_labels(props, data) && is_built_in(data) {
        return Err(refusal(table_name, name_of(data)));
    }
    Ok(())
}

/// Refuses an update that would keep a created, acknowledged or resolved state to some labels.
/// One that gives no labels costs nothing: no update moves the mark of such a state to another
/// (`state_order_guard`), so none makes one out of a state that has labels already.
///
/// # Errors
///
/// The refusal, or when the states it writes cannot be read.
pub async fn before_update(ctx: HookContext<'_>, update_by: &mut UpdateBy) -> Result<(), DbError> {
    if !gives_labels(&update_by.props, &update_by.data) {
        return Ok(());
    }
    let mut select = Map::from_iter([("name".to_string(), json!(true))]);
    select.extend(BUILT_IN_FLAGS.map(|flag| (flag.to_string(), json!(true))));
    let states = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    match states.iter().find(|state| is_built_in(state)) {
        Some(state) => Err(refusal(ctx.table.table_name, name_of(state))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SSL: &str = "a0000000-0000-4000-8000-000000000001";
    const CDN: &str = "a0000000-0000-4000-8000-000000000002";

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn only_for(labels: &[&str]) -> PgRow {
        let labels: Vec<Value> = labels.iter().map(|id| json!({"_id": id})).collect();
        row(json!({"name": "CSR sent", "onlyForLabels": labels}))
    }

    fn labels(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_state_is_offered_on_a_record_with_any_of_its_labels() {
        assert!(is_offered_on(&only_for(&[SSL]), &labels(&[SSL])));
        assert!(is_offered_on(&only_for(&[SSL, CDN]), &labels(&[CDN])));
        assert!(!is_offered_on(&only_for(&[SSL]), &labels(&[CDN])));
        assert!(!is_offered_on(&only_for(&[SSL]), &labels(&[])));
        // Ids are the same whatever their case.
        let upper = SSL.to_uppercase();
        assert!(is_offered_on(&only_for(&[&upper]), &labels(&[SSL])));
    }

    #[test]
    fn a_state_without_labels_is_offered_on_every_record() {
        for state in [
            only_for(&[]),
            row(json!({"name": "Paused"})),
            row(json!({"name": "Paused", "onlyForLabels": null})),
        ] {
            assert!(is_offered_on(&state, &labels(&[])), "{state:?}");
            assert!(is_offered_on(&state, &labels(&[SSL])), "{state:?}");
        }
    }

    #[test]
    fn a_state_oneuptime_moves_records_into_is_offered_on_every_record() {
        for flag in BUILT_IN_FLAGS {
            let mut state = only_for(&[SSL]);
            state.insert(flag.to_string(), json!(true));
            assert!(is_offered_on(&state, &labels(&[])), "{flag}");
            state.insert(flag.to_string(), json!(false));
            assert!(!is_offered_on(&state, &labels(&[])), "{flag}");
        }
    }

    #[test]
    fn a_built_in_state_is_not_created_with_labels() {
        let create = |data: Value, props: InteractionProps| {
            before_create("AlertState", &CreateBy::new(row(data), props))
        };
        let member = InteractionProps::default;
        let resolved = json!({
            "name": " Resolved ", "isResolvedState": true, "onlyForLabels": [{"_id": SSL}],
        });
        assert_eq!(
            create(resolved.clone(), member()),
            Err(DbError::BadData(
                "\"Resolved\" is offered on every alert, because OneUptime moves alerts into it by itself. Only a state of your own can be for some labels alone: leave onlyForLabels empty here."
                    .to_string()
            ))
        );
        // OneUptime's own writes are trusted.
        assert_eq!(create(resolved, InteractionProps::root()), Ok(()));
        // A state of the project's own has the labels it is given, and a built-in one has none.
        let own = json!({"name": "CSR sent", "onlyForLabels": [SSL]});
        assert_eq!(create(own, member()), Ok(()));
        let built_in = json!({"name": "Resolved", "isResolvedState": true, "onlyForLabels": []});
        assert_eq!(create(built_in, member()), Ok(()));
    }

    #[test]
    fn a_refusal_names_the_state_and_its_records() {
        let said = |table: &str, name: Option<&str>| refusal(table, name).to_string();
        let incident = said("IncidentState", Some("Identified"));
        let expected = "\"Identified\" is offered on every incident, because OneUptime moves incidents into it by itself.";
        assert!(incident.contains(expected), "{incident}");
        for nameless in [Some("  "), None] {
            let alert = said("AlertState", nameless);
            assert!(
                alert.contains("This state is offered on every alert,"),
                "{alert}"
            );
        }
    }
}
