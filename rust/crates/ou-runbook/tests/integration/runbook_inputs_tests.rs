//! Runbook inputs as Node reads them (`packages/Common/Types/Runbook/RunbookInputs.ts`):
//! what a body may hold, and the variables a Bash step gets from it.

use ou_runbook::{
    build_runbook_input_env, runbook_input_variable_name, validate_runbook_inputs,
    RunbookInputsRefusal,
};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_variable_name_is_written_as_javascript_writes_it() -> TestResult {
    // `toUpperCase` turns ß into SS, letters both.
    assert_eq!(
        runbook_input_variable_name("straße").as_deref(),
        Some("ONEUPTIME_INPUT_STRASSE")
    );
    // A name's length is counted in UTF-16 units, not bytes: 61 here.
    let accented = format!("{}a", "é".repeat(60));
    assert_eq!(
        runbook_input_variable_name(&accented),
        Some(format!("ONEUPTIME_INPUT_{}A", "_".repeat(60)))
    );
    // Over 100 units is no variable: an emoji is two.
    assert_eq!(runbook_input_variable_name(&"\u{1F600}".repeat(51)), None);
    assert_eq!(
        runbook_input_variable_name(&"a".repeat(100)),
        Some(format!("ONEUPTIME_INPUT_{}", "A".repeat(100)))
    );
    assert_eq!(runbook_input_variable_name(""), None);
    assert_eq!(runbook_input_variable_name("--"), None);
    Ok(())
}

#[test]
fn an_empty_text_body_is_no_inputs() -> TestResult {
    // Node: no body, null or "" are all no inputs.
    assert_eq!(
        validate_runbook_inputs(Some(&json!("")), None),
        Ok(Map::new())
    );
    assert_eq!(
        validate_runbook_inputs(Some(&Value::Null), None),
        Ok(Map::new())
    );
    assert_eq!(validate_runbook_inputs(None, None), Ok(Map::new()));
    assert_eq!(
        validate_runbook_inputs(Some(&json!("x")), None),
        Err(RunbookInputsRefusal::NotAnObject)
    );
    assert_eq!(
        validate_runbook_inputs(Some(&json!([1])), None),
        Err(RunbookInputsRefusal::NotAnObject)
    );
    Ok(())
}

#[test]
fn a_bash_step_gets_each_input_once_and_the_whole_object() -> TestResult {
    let inputs = json!({
        "host-name": "web-01",
        "host_name": "web-02",
        "count": 3,
        "dry": true,
        "none": null,
        "nested": {"a": [1, "x\u{0}y"]},
        "nul": "a\u{0}b",
        "---": "no letters",
    });
    let Value::Object(map) = inputs else {
        return Err("inputs are an object".into());
    };
    let env = build_runbook_input_env(&map, Some("Webhook"));
    // `host-name` and `host_name` both become ONEUPTIME_INPUT_HOST_NAME:
    // the first wins.
    assert_eq!(
        env.get("ONEUPTIME_INPUT_HOST_NAME").map(String::as_str),
        Some("web-01")
    );
    assert_eq!(
        env.get("ONEUPTIME_INPUT_COUNT").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        env.get("ONEUPTIME_INPUT_DRY").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        env.get("ONEUPTIME_INPUT_NONE").map(String::as_str),
        Some("")
    );
    // JSON text never holds a raw NUL (it is written \u0000), so a nested
    // one is kept; a text value holding one is left out.
    assert_eq!(
        env.get("ONEUPTIME_INPUT_NESTED").map(String::as_str),
        Some(r#"{"a":[1,"x\u0000y"]}"#)
    );
    assert_eq!(env.get("ONEUPTIME_INPUT_NUL"), None);
    assert_eq!(env.get("ONEUPTIME_INPUT____"), None);
    let whole = env
        .get("ONEUPTIME_INPUTS")
        .ok_or("the whole object is missing")?;
    assert!(whole.contains(r#""nul":"a\u0000b""#), "{whole}");
    assert_eq!(
        env.get("ONEUPTIME_TRIGGER").map(String::as_str),
        Some("Webhook")
    );
    // A trigger holding a NUL is left out.
    let env = build_runbook_input_env(&Map::new(), Some("a\u{0}b"));
    assert_eq!(env.get("ONEUPTIME_TRIGGER"), None);
    assert_eq!(env.get("ONEUPTIME_INPUTS").map(String::as_str), Some("{}"));
    // Past 100 variables the rest are only in ONEUPTIME_INPUTS.
    let many: Map<String, Value> = (0..105).map(|i| (format!("k{i:03}"), json!(i))).collect();
    let env = build_runbook_input_env(&many, None);
    assert_eq!(
        env.keys()
            .filter(|k| k.starts_with("ONEUPTIME_INPUT_"))
            .count(),
        100
    );
    assert!(env
        .get("ONEUPTIME_INPUTS")
        .is_some_and(|w| w.contains("k104")));
    Ok(())
}

#[test]
fn plain_values_at_any_depth_are_kept_as_sent() -> TestResult {
    let body = json!({"a": null, "b": true, "c": 1.5, "d": [null, false, -2, {"e": "x"}]});
    let Value::Object(expected) = body.clone() else {
        return Err("the body is an object".into());
    };
    assert_eq!(validate_runbook_inputs(Some(&body), Some(80)), Ok(expected));
    Ok(())
}
