//! Every list a Node model keeps through a join table (`@JoinTable`), as its model file names
//! it: the relation names the same join table, and `join_table_columns` names the same columns
//! for the model's record and the related one.

use ou_db_pg::{find_relation, find_table, join_table_columns};
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What follows `marker` in `source`, up to the next double quote.
fn quoted_after<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
    let start = source.find(marker)? + marker.len();
    source[start..].split('"').next()
}

/// One `@JoinTable` of a model file: the model's table, the relation's property, the join
/// table, and its columns naming the model's record and the related one.
struct NodeJoinTable {
    table: String,
    relation: String,
    join_table: String,
    columns: (String, String),
}

/// Node's model files: the `.ts` files of its models' folder (their base classes sit in a folder
/// of their own).
fn model_sources() -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let models = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/Common/Models/DatabaseModels");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(models)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "ts") {
            sources.push(std::fs::read_to_string(path)?);
        }
    }
    Ok(sources)
}

/// Every `@JoinTable` of Node's model files.
fn node_join_tables() -> Result<Vec<NodeJoinTable>, Box<dyn std::error::Error>> {
    let mut found = Vec::new();
    for source in model_sources()? {
        let Some(entity) = source.find("\n@Entity({") else {
            continue;
        };
        let table = quoted_after(&source[entity..], "name: \"").ok_or("the table name")?;
        for declaration in source.split("@JoinTable({").skip(1) {
            let (options, rest) = declaration.split_once("})").ok_or("the options")?;
            let relation = rest
                .split("public ")
                .nth(1)
                .and_then(|property| property.split(['?', ':']).next())
                .ok_or("the property")?;
            // The column a column object (`joinColumn: { name: "..." }`) names.
            let column = |key: &str| {
                options
                    .find(key)
                    .and_then(|at| quoted_after(&options[at..], "name: \""))
                    .ok_or(format!("{table}.{relation}: {key}"))
            };
            let join_table = options
                .split('{')
                .next()
                .and_then(|top| quoted_after(top, "name: \""))
                .ok_or(format!("{table}.{relation}: name"))?;
            found.push(NodeJoinTable {
                table: table.to_string(),
                relation: relation.trim().to_string(),
                join_table: join_table.to_string(),
                columns: (
                    column("joinColumn: {")?.to_string(),
                    column("inverseJoinColumn: {")?.to_string(),
                ),
            });
        }
    }
    Ok(found)
}

#[test]
fn every_join_table_is_read_through_the_columns_node_names() -> TestResult {
    let node = node_join_tables()?;
    assert_eq!(node.len(), 515);
    for list in &node {
        let label = format!("{}.{}", list.table, list.relation);
        let table = find_table(&list.table).ok_or(label.clone())?;
        let relation = find_relation(table, &list.relation).ok_or(label.clone())?;
        assert_eq!(
            relation.join_table,
            Some(list.join_table.as_str()),
            "{label}"
        );
        let columns = join_table_columns(table, relation);
        assert_eq!(
            (columns.0.as_str(), columns.1.as_str()),
            (list.columns.0.as_str(), list.columns.1.as_str()),
            "{label}"
        );
    }
    Ok(())
}
