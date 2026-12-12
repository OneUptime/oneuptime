//! The JSON steps (Node's `JsonToText.ts`, `TextToJson.ts` and
//! `MergeJson.ts`) and the Log step (`Log.ts`).
//!
//! Node reads JSON written as text with `JSON.parse`, and falls back to
//! JSON5 when that fails, failing the run with JSON5's message when both
//! do. There is no JSON5 reader here: text that is not JSON fails the run
//! (or takes Text to JSON's error port) with serde_json's message instead.

use serde_json::{json, Map, Value};

use crate::components::ComponentRunOutcome;
use crate::js;
use crate::types::WorkflowError;

fn bad_data(message: String) -> WorkflowError {
    WorkflowError::BadData(message)
}

/// Reads an argument the way the JSON steps do: something must be there
/// (`!value` fails with "<NAME> is undefined."), text is parsed, and what
/// it holds must be what JavaScript calls an object: an object, a list or
/// null.
fn read_object_arg(
    args: &Map<String, Value>,
    key: &str,
    name: &str,
) -> Result<Value, WorkflowError> {
    let Some(value) = args.get(key).filter(|value| js::is_truthy(value)) else {
        return Err(bad_data(format!("{name} is undefined.")));
    };
    let value = match value {
        Value::String(text) => serde_json::from_str(text)
            .map_err(|err| bad_data(format!("{name} could not be read as JSON: {err}")))?,
        other => other.clone(),
    };
    match value {
        Value::Null | Value::Array(_) | Value::Object(_) => Ok(value),
        Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            Err(bad_data(format!("{name} is should be of type object.")))
        }
    }
}

/// `{ ...value }`: an object's fields, a list's items under their indexes,
/// nothing for null.
fn spread(value: Value) -> Map<String, Value> {
    match value {
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// JSON to Text: the JSON written as text (an object's keys sorted; see
/// [`crate::js`]).
pub(crate) fn run_json_to_text(
    args: &Map<String, Value>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let value = read_object_arg(args, "json", "JSON")?;
    Ok(ComponentRunOutcome::ok(
        "success",
        json!({ "text": js::json_stringify(&value) }),
    ))
}

/// Text to JSON: text holding a JSON object, read. Text that holds no
/// object takes the error port.
pub(crate) fn run_text_to_json(
    args: &Map<String, Value>,
    logs: &mut Vec<String>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let text = match args.get("text").filter(|value| js::is_truthy(value)) {
        None => return Err(bad_data("text is undefined.".to_string())),
        Some(Value::String(text)) => text,
        Some(_) => return Err(bad_data("text is should be of type string.".to_string())),
    };
    match serde_json::from_str::<Value>(text) {
        Ok(object @ Value::Object(_)) => Ok(ComponentRunOutcome::ok(
            "success",
            json!({ "json": object }),
        )),
        _ => {
            logs.push("text is not in the correct format.".to_string());
            Ok(ComponentRunOutcome::ok("error", json!({})))
        }
    }
}

/// Merge JSON: the fields of both, the second's winning.
pub(crate) fn run_merge_json(
    args: &Map<String, Value>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let mut merged = spread(read_object_arg(args, "json1", "JSON1")?);
    merged.extend(spread(read_object_arg(args, "json2", "JSON2")?));
    Ok(ComponentRunOutcome::ok(
        "success",
        json!({ "json": merged }),
    ))
}

/// Log: writes the value to the run's log, as Node's workflow log writes a
/// value: text as it is, anything else as JSON.
pub(crate) fn run_log(args: &Map<String, Value>, logs: &mut Vec<String>) -> ComponentRunOutcome {
    logs.push("Value: ".to_string());
    logs.push(match args.get("value") {
        None => "undefined".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(value) => js::json_stringify(value),
    });
    ComponentRunOutcome::ok("out", json!({}))
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's steps do with the same arguments.

    use super::*;

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// The port and values, or the error the run fails with.
    fn outcome(
        result: Result<ComponentRunOutcome, WorkflowError>,
    ) -> Result<(String, Value), String> {
        result
            .map(|outcome| (outcome.execute_port, outcome.return_values))
            .map_err(|err| err.to_string())
    }

    fn json_to_text(value: Value) -> Result<(String, Value), String> {
        outcome(run_json_to_text(&args(value)))
    }

    fn merge(value: Value) -> Result<(String, Value), String> {
        outcome(run_merge_json(&args(value)))
    }

    fn success(values: Value) -> Result<(String, Value), String> {
        Ok(("success".to_string(), values))
    }

    #[test]
    fn json_to_text_writes_objects_lists_and_null() {
        assert_eq!(
            json_to_text(json!({ "json": { "b": 1, "a": [1, 2.5, null] } })),
            success(json!({ "text": "{\"a\":[1,2.5,null],\"b\":1}" }))
        );
        assert_eq!(
            json_to_text(json!({ "json": "{\"a\": 1}" })),
            success(json!({ "text": "{\"a\":1}" }))
        );
        assert_eq!(
            json_to_text(json!({ "json": "[1, 2]" })),
            success(json!({ "text": "[1,2]" }))
        );
        assert_eq!(
            json_to_text(json!({ "json": "null" })),
            success(json!({ "text": "null" }))
        );
        assert_eq!(
            json_to_text(json!({ "json": [1, "a"] })),
            success(json!({ "text": "[1,\"a\"]" }))
        );
        for nothing in [
            json!({}),
            json!({ "json": null }),
            json!({ "json": "" }),
            json!({ "json": 0 }),
            json!({ "json": false }),
        ] {
            assert_eq!(json_to_text(nothing), Err("JSON is undefined.".to_string()));
        }
        for not_an_object in [json!("5"), json!("\"text\""), json!(5), json!(true)] {
            let result = json_to_text(json!({ "json": not_an_object }));
            assert_eq!(result, Err("JSON is should be of type object.".to_string()));
        }
        assert_eq!(
            json_to_text(json!({ "json": "{not json" })),
            Err(
                "JSON could not be read as JSON: key must be a string at line 1 column 2"
                    .to_string()
            )
        );
    }

    #[test]
    fn text_to_json_reads_an_object_or_takes_the_error_port() {
        let mut logs = Vec::new();
        let read = run_text_to_json(&args(json!({ "text": "{\"a\": {\"b\": 1}}" })), &mut logs);
        assert_eq!(
            outcome(read),
            success(json!({ "json": { "a": { "b": 1 } } }))
        );
        assert!(logs.is_empty());
        for not_an_object in ["[1]", "null", "5", "{not json"] {
            let mut logs = Vec::new();
            let read = run_text_to_json(&args(json!({ "text": not_an_object })), &mut logs);
            assert_eq!(outcome(read), Ok(("error".to_string(), json!({}))));
            assert_eq!(logs, ["text is not in the correct format."]);
        }
        let failures = [
            (json!({}), "text is undefined."),
            (json!({ "text": "" }), "text is undefined."),
            (json!({ "text": 0 }), "text is undefined."),
            (json!({ "text": 5 }), "text is should be of type string."),
            (
                json!({ "text": { "a": 1 } }),
                "text is should be of type string.",
            ),
        ];
        for (value, message) in failures {
            let read = run_text_to_json(&args(value), &mut logs);
            assert_eq!(outcome(read), Err(message.to_string()));
        }
    }

    #[test]
    fn merge_json_spreads_the_second_over_the_first() {
        assert_eq!(
            merge(json!({ "json1": { "a": 1, "b": 1 }, "json2": { "b": 2, "c": 3 } })),
            success(json!({ "json": { "a": 1, "b": 2, "c": 3 } }))
        );
        assert_eq!(
            merge(json!({ "json1": "{\"a\": 1}", "json2": "{\"a\": 2}" })),
            success(json!({ "json": { "a": 2 } }))
        );
        assert_eq!(
            merge(json!({ "json1": [10, 20], "json2": { "1": "x" } })),
            success(json!({ "json": { "0": 10, "1": "x" } }))
        );
        assert_eq!(
            merge(json!({ "json1": "null", "json2": { "a": 1 } })),
            success(json!({ "json": { "a": 1 } }))
        );
        let failures = [
            (json!({ "json2": { "a": 1 } }), "JSON1 is undefined."),
            (
                json!({ "json1": 5, "json2": { "a": 1 } }),
                "JSON1 is should be of type object.",
            ),
            (
                json!({ "json1": "5", "json2": { "a": 1 } }),
                "JSON1 is should be of type object.",
            ),
            (json!({ "json1": { "a": 1 } }), "JSON2 is undefined."),
            (
                json!({ "json1": { "a": 1 }, "json2": "" }),
                "JSON2 is undefined.",
            ),
            (
                json!({ "json1": { "a": 1 }, "json2": true }),
                "JSON2 is should be of type object.",
            ),
        ];
        for (value, message) in failures {
            assert_eq!(merge(value), Err(message.to_string()));
        }
    }

    #[test]
    fn log_writes_the_value_as_the_workflow_log_does() {
        let values = [
            (json!({ "value": "hello" }), "hello"),
            (json!({ "value": { "a": [1, 2] } }), "{\"a\":[1,2]}"),
            (json!({ "value": [1, "a"] }), "[1,\"a\"]"),
            (json!({ "value": 5.0 }), "5"),
            (json!({ "value": null }), "null"),
            (json!({}), "undefined"),
            (json!({ "message": "ignored" }), "undefined"),
        ];
        for (value, line) in values {
            let mut logs = Vec::new();
            let outcome = run_log(&args(value), &mut logs);
            assert_eq!(
                (outcome.execute_port.as_str(), outcome.return_values),
                ("out", json!({}))
            );
            assert_eq!(logs, ["Value: ", line]);
        }
    }
}
