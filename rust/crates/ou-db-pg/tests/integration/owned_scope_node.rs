//! What the Owned scope reads off each model, pinned to Node's `OwnedScopePermission`.
//!
//! `fixtures/node_owned_scope.json` is what Node read off every model of `AllModelTypes`: the
//! record its rows take their owners from (`getOwnedThrough`: the column naming it, the kinds,
//! and whether it is an owner table), whether its records have owners (`hasOwners`), whether the
//! scope leaves its reads alone (`leavesReadsAlone`), the operations the scope narrows on it
//! (`narrowsRecords`) and the tables its records hand their owners to, in Node's order
//! (`getTablesOwnedThrough`). The models the scope has nothing of - no owners, nothing narrowed,
//! no table taking its owners from them - are listed by table alone: each by the table it is
//! kept in, also the two whose metadata in Node gave another name (#14704). Seven models that
//! Node left out take their owners from another too (#18503): a status page's resources, rules and
//! announcements, a host's log sessions and a service's source maps. So do sixteen that only have
//! to name a record with owners (#18600), two of them links that name two (`orKey`). An AI insight
//! takes them from the resource it is about, of whatever kind (#18911). A user override on an
//! on-call schedule takes them from the schedule, and not from a policy (`orOn`, #16273). A user
//! group takes them from the on-call schedules it follows.

use ou_db_pg::{
    find_table, has_owners, leaves_reads_alone, narrows_records, owned_through,
    tables_owned_through, DatabaseRequestType, OwnerTableRegistry, TableOwnedThrough,
    OWNED_THROUGH,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const OPERATIONS: [DatabaseRequestType; 4] = [
    DatabaseRequestType::Create,
    DatabaseRequestType::Read,
    DatabaseRequestType::Update,
    DatabaseRequestType::Delete,
];

fn node() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_owned_scope.json"))
}

/// What Rust reads off `table_name`, in the fixture's terms.
fn reading_of(table_name: &str) -> Result<Value, Box<dyn Error>> {
    let table = find_table(table_name).ok_or_else(|| format!("{table_name} is no table"))?;
    let mut reading = json!({ "tableName": table.table_name });
    if let Some(model) = owned_through(table.table_name) {
        reading["ownedThrough"] = json!({
            "key": model.key,
            "parents": model.parents,
            "isOwnerTable": model.is_owner_table,
        });
        if let Some(or_key) = model.or_key {
            reading["ownedThrough"]["orKey"] = json!(or_key);
        }
        if let Some(other) = model.or_on {
            reading["ownedThrough"]["orOn"] = json!({ "key": other.key, "parents": other.parents });
        }
    }
    reading["hasOwners"] = json!(has_owners(table));
    reading["leavesReadsAlone"] = json!(leaves_reads_alone(table.table_name));
    reading["narrows"] = json!(OPERATIONS
        .iter()
        .filter(|op| narrows_records(table, **op))
        .map(|op| op.verb())
        .collect::<Vec<_>>());
    reading["tables"] = json!(tables_owned_through(table)
        .iter()
        .map(TableOwnedThrough::to_json)
        .collect::<Vec<_>>());
    Ok(reading)
}

#[test]
fn every_model_is_read_as_node_reads_it() -> TestResult {
    let node = node()?;
    let models = node["models"].as_array().ok_or("no models")?;
    for model in models {
        let table_name = model["tableName"].as_str().ok_or("no table name")?;
        assert_eq!(reading_of(table_name)?, *model, "{table_name}");
    }
    let nothing = node["modelsTheScopeHasNothingOf"]
        .as_array()
        .ok_or("no models the scope has nothing of")?;
    for table_name in nothing {
        let table_name = table_name.as_str().ok_or("not a table name")?;
        assert_eq!(
            reading_of(table_name)?,
            json!({
                "tableName": table_name,
                "hasOwners": false,
                "leavesReadsAlone": false,
                "narrows": [],
                "tables": [{ "tableName": table_name, "key": "_id", "operations": [] }],
            }),
            "{table_name}"
        );
    }
    // Every model Node read, and no other, takes its owners from another.
    let named: HashSet<&str> = models
        .iter()
        .filter(|model| model.get("ownedThrough").is_some())
        .filter_map(|model| model["tableName"].as_str())
        .collect();
    let listed: HashSet<&str> = OWNED_THROUGH.iter().map(|model| model.table_name).collect();
    assert_eq!(listed, named);
    Ok(())
}

#[test]
fn the_owner_tables_listed_are_the_registrys() -> TestResult {
    for entry in OwnerTableRegistry::ALL {
        for owner_table in [entry.owner_user_table, entry.owner_team_table] {
            let model =
                owned_through(owner_table).ok_or_else(|| format!("{owner_table} is not listed"))?;
            assert_eq!(
                (model.key, model.parents, model.is_owner_table),
                (entry.fk_column, &[entry.table_name][..], true),
                "{owner_table}"
            );
        }
    }
    assert_eq!(
        OWNED_THROUGH
            .iter()
            .filter(|model| model.is_owner_table)
            .count(),
        OwnerTableRegistry::ALL.len() * 2
    );
    // Each model is listed once, and every table it and its parents name is one.
    let mut seen = HashSet::new();
    for model in OWNED_THROUGH {
        assert!(seen.insert(model.table_name), "{}", model.table_name);
        assert!(
            find_table(model.table_name).is_some(),
            "{}",
            model.table_name
        );
        for parent in model.parents {
            assert!(find_table(parent).is_some(), "{parent}");
        }
    }
    Ok(())
}
