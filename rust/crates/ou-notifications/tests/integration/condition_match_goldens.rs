//! Workspace rule conditions pinned to Node's `doesConditionMatch`
//! (`tests/fixtures/node_rules/conditions.json`): every condition, for values
//! that are missing, one text or a list, against condition values of each kind,
//! as Node answered them.

use ou_notifications::{does_condition_value_match, ConditionType, ConditionValue};
use serde::Deserialize;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[derive(Deserialize)]
struct Fixture {
    cases: Vec<(
        ConditionType,
        Option<ConditionValue>,
        Option<ConditionValue>,
        bool,
    )>,
}

#[test]
fn every_condition_holds_where_nodes_holds() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_rules/conditions.json"
    );
    let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    assert_eq!(fixture.cases.len(), 3_840);
    let wrong: Vec<String> = fixture
        .cases
        .iter()
        .filter(|(condition, value, filter, matches)| {
            does_condition_value_match(value.as_ref(), *condition, filter.as_ref()) != *matches
        })
        .map(|case| format!("{case:?}"))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}
