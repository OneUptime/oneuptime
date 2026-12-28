//! A log recording rule's definition is refused in the words of the dashboard's editor, and stored
//! as the editor stores it (#17170).

use ou_telemetry::log_recording_rule_definition::log_recording_rule_definition_to_store;
use serde::Deserialize;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Definitions, each with what the editor (`LogRecordingRuleDefinition.ts`) says is wrong with it
/// or stores for it. `LogRecordingRuleDefinitionForServer.test.ts` holds the editor to the same
/// file.
const CASES: &str = include_str!("../fixtures/log_recording_rule_definitions.json");

#[derive(Deserialize)]
struct Case {
    definition: Value,
    refusal: Option<String>,
    stored: Option<Value>,
}

#[test]
fn a_definition_is_answered_as_the_editor_answers_it() -> TestResult {
    let cases: Vec<Case> = serde_json::from_str(CASES)?;
    assert!(cases.len() > 80, "{} definitions", cases.len());
    for case in cases {
        let answer = log_recording_rule_definition_to_store(Some(&case.definition));
        let (stored, refusal) = match answer {
            Ok(stored) => (Some(stored), None),
            Err(refusal) => (None, Some(refusal.0)),
        };
        assert_eq!(
            (stored, refusal),
            (case.stored, case.refusal),
            "{}",
            case.definition
        );
    }
    let none = log_recording_rule_definition_to_store(None).map_err(|refusal| refusal.0);
    assert_eq!(none, Err("Definition is required.".to_string()));
    Ok(())
}
