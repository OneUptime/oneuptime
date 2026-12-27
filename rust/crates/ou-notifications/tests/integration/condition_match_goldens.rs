//! Workspace rule conditions pinned to Node's `doesConditionMatch`
//! (`tests/fixtures/node_rules/conditions.json`): every condition, for values
//! that are missing, one text or a list, against condition values of each kind,
//! as Node answered them.
//!
//! In one thing Node was wrong: a condition such as Is Empty compares with nothing, and it never
//! held where it had no value, so a rule with one posted nothing (#20598).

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
    let any_value = ConditionValue::Text("x".to_owned());
    let wrong: Vec<String> = fixture
        .cases
        .iter()
        .filter(|(condition, value, filter, matches)| {
            let value = value.as_ref();
            let matches = if condition.takes_no_value() && filter.is_none() {
                does_condition_value_match(value, *condition, Some(&any_value))
            } else {
                *matches
            };
            does_condition_value_match(value, *condition, filter.as_ref()) != matches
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
