//! No row is sent to ClickHouse with the keys of its attributes or labels beside them (#12622),
//! as ClickHouse works those out (`ou-db-ch/tests/integration/keys_of_attributes.rs`). A row that
//! came with them would be stored just the same. But it would be longer on its way, and count for
//! more against its project's ingestion budgets than the project is billed for.

mod sources;

use sources::{server_files, without_tests};
use std::collections::BTreeSet;
use std::error::Error;

/// The columns that ClickHouse fills with the keys of another.
const COLUMNS_OF_KEYS: [&str; 2] = ["attributeKeys", "labelKeys"];

/// Code that gives something else the name of such a column: the file, from its crate on, and what
/// it is there.
const ANOTHER_THING: &[(&str, &str)] = &[
    (
        "ou-domain-platform/src/data_security/ai/scrub_plan.rs",
        "The attributes a scrub rule reads, saved with the rule.",
    ),
    (
        "ou-domain-platform/src/data_security/telemetry/scrub_it.rs",
        "The attributes a scrub rule reads, saved with the rule.",
    ),
    ("ou-mcp/src/toolbox/changes.rs", "What a search asks for."),
];

/// Whether `code` gives such a column a value: in JSON, or in a map of columns.
fn gives_keys(code: &str) -> bool {
    let code: String = without_tests(code).split_whitespace().collect();
    COLUMNS_OF_KEYS.iter().any(|column| {
        code.contains(&format!(r#""{column}":"#)) || code.contains(&format!(r#"insert("{column}""#))
    })
}

#[test]
fn a_column_of_keys_is_given_a_value_nowhere() -> Result<(), Box<dyn Error>> {
    assert!(gives_keys(r#"json!({ "attributeKeys": keys })"#));
    assert!(gives_keys("row.insert(\n    \"labelKeys\".into(),"));
    assert!(!gives_keys(r#""attributeKeys" => Some(keys),"#));

    let mut given = BTreeSet::new();
    for (file, path) in server_files()? {
        if gives_keys(&std::fs::read_to_string(path)?) {
            given.insert(file);
        }
    }
    let another_thing = ANOTHER_THING.iter().map(|(file, _)| (*file).to_string());
    assert_eq!(given, another_thing.collect::<BTreeSet<_>>());
    Ok(())
}
