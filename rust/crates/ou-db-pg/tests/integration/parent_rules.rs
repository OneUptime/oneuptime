//! Every model Node reads through another record (`@CanAccessIfCanReadOn`), as its model file
//! declares it: the parent registry (`parent_access_rule`) names the same relation for each and
//! for no other model, and holds the parent read optional (`isParentReadOptional`) for the same
//! ones. A list of parents (an announcement's status pages, a user group's on-call schedules) is
//! followed by `parent_list_rule`.

use ou_db_pg::{is_parent_read_optional, parent_access_rule, parent_list_rule};
use ou_schema_ir::pg_tables;
use std::collections::BTreeMap;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The models read through a list of parents.
const READ_THROUGH_A_LIST: &[&str] = &[
    "StatusPageAnnouncement",
    "StatusPageAnnouncementTemplate",
    "WorkspaceUserGroup",
];

/// What follows `marker` in `source`, up to the next double quote.
fn quoted_after<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
    let start = source.find(marker)? + marker.len();
    source[start..].split('"').next()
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

/// Each Node model's table, with the relation it is read through and whether reading the parent
/// is optional, from the model files.
fn node_rules() -> Result<BTreeMap<String, (String, bool)>, Box<dyn std::error::Error>> {
    let mut rules = BTreeMap::new();
    for source in model_sources()? {
        let Some(relation) = quoted_after(&source, "\n@CanAccessIfCanReadOn(\"") else {
            continue;
        };
        let declaration = source
            .split("\n@CanAccessIfCanReadOn(")
            .nth(1)
            .and_then(|rest| rest.split(')').next())
            .ok_or("the declaration")?;
        let table_meta = source
            .find("@TableMetadata({")
            .ok_or("the table metadata")?;
        let table = quoted_after(&source[table_meta..], "tableName: \"").ok_or("the table name")?;
        rules.insert(
            table.to_string(),
            (
                relation.to_string(),
                declaration.contains("isParentReadOptional: true"),
            ),
        );
    }
    Ok(rules)
}

#[test]
fn every_model_node_reads_through_another_has_its_parent_rule() -> TestResult {
    let node = node_rules()?;
    assert_eq!(node.len(), 221);
    let tables: Vec<&str> = pg_tables().iter().map(|table| table.table_name).collect();
    for name in node.keys() {
        assert!(tables.contains(&name.as_str()), "{name}");
    }
    for table in pg_tables() {
        let name = table.table_name;
        let declared = node.get(name);
        let rule = parent_access_rule(table).map(|rule| rule.parent_relation);
        let list = parent_list_rule(table).map(|rule| rule.parent_relation);
        if READ_THROUGH_A_LIST.contains(&name) {
            assert_eq!(rule, None, "{name}");
            assert_eq!(
                list.as_ref(),
                declared.map(|(relation, _)| relation),
                "{name}"
            );
        } else {
            assert_eq!(
                rule.as_ref(),
                declared.map(|(relation, _)| relation),
                "{name}"
            );
            assert_eq!(list, None, "{name}");
        }
        let optional = declared.is_some_and(|&(_, optional)| optional);
        assert_eq!(is_parent_read_optional(name), optional, "{name}");
    }
    Ok(())
}
