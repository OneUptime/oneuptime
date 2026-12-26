//! The JSON steps (Node's `JsonToText.ts`, `TextToJson.ts` and
//! `MergeJson.ts`) and the Log step (`Log.ts`).
//!
//! JSON written as text is read as people write it (see `json_tolerant`).
//! Text that is no JSON fails the run, or takes Text to JSON's error port.

use ou_config::js_json::{self, JsObject, JsValue};

use crate::components::ComponentRunOutcome;
use crate::js;
use crate::json_tolerant::parse_tolerant;
use crate::step_log::StepLog;
use crate::types::WorkflowError;

fn bad_data(message: String) -> WorkflowError {
    WorkflowError::BadData(message)
}

/// Reads an argument the way the JSON steps do: something must be there
/// (`!value` fails with "<NAME> is undefined."), text is parsed, and what
/// it holds must be what JavaScript calls an object: an object, a list or
/// null.
fn read_object_arg(args: &JsObject, key: &str, name: &str) -> Result<JsValue, WorkflowError> {
    let Some(value) = args.get(key).filter(js::is_truthy) else {
        return Err(bad_data(format!("{name} is undefined.")));
    };
    let value = match value {
        JsValue::String(text) => parse_tolerant(text)
            .map_err(|err| bad_data(format!("{name} could not be read as JSON: {err}")))?,
        other => other.clone(),
    };
    match value {
        JsValue::Null | JsValue::Array(_) | JsValue::Object(_) => Ok(value),
        JsValue::Bool(_) | JsValue::Number(_) | JsValue::String(_) => {
            Err(bad_data(format!("{name} is should be of type object.")))
        }
    }
}

/// `{ ...value }`: an object's fields, a list's items under their indexes,
/// nothing for null.
fn spread(value: JsValue) -> JsObject {
    match value {
        JsValue::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        JsValue::Object(fields) => fields,
        _ => JsObject::new(),
    }
}

/// JSON to Text: the JSON written as text.
pub(crate) fn run_json_to_text(args: &JsObject) -> Result<ComponentRunOutcome, WorkflowError> {
    let value = read_object_arg(args, "json", "JSON")?;
    let text = js_json::stringify(&value).into();
    let values = JsObject::from([("text", text)]);
    Ok(ComponentRunOutcome::ok("success", values))
}

/// Text to JSON: text holding a JSON object, read. Text that holds no
/// object takes the error port.
pub(crate) fn run_text_to_json(
    args: &JsObject,
    logs: &mut StepLog,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let text = match args.get("text").filter(js::is_truthy) {
        None => return Err(bad_data("text is undefined.".to_string())),
        Some(JsValue::String(text)) => text,
        Some(_) => return Err(bad_data("text is should be of type string.".to_string())),
    };
    match parse_tolerant(text) {
        Ok(object @ JsValue::Object(_)) => {
            let values = JsObject::from([("json", object)]);
            Ok(ComponentRunOutcome::ok("success", values))
        }
        _ => {
            logs.push("text is not in the correct format.".to_string());
            Ok(ComponentRunOutcome::ok("error", JsObject::new()))
        }
    }
}

/// Merge JSON: the fields of both, the second's winning.
pub(crate) fn run_merge_json(args: &JsObject) -> Result<ComponentRunOutcome, WorkflowError> {
    let mut merged = spread(read_object_arg(args, "json1", "JSON1")?);
    for (key, value) in spread(read_object_arg(args, "json2", "JSON2")?) {
        merged.insert(key, value);
    }
    let values = JsObject::from([("json", merged.into())]);
    Ok(ComponentRunOutcome::ok("success", values))
}

/// Log: writes the value to the run's log, as Node's workflow log writes a
/// value: text as it is, anything else as JSON.
pub(crate) fn run_log(args: &JsObject, logs: &mut StepLog) -> ComponentRunOutcome {
    logs.push("Value: ".to_string());
    logs.push(match args.get("value") {
        None => "undefined".to_string(),
        Some(JsValue::String(text)) => text.clone(),
        Some(value) => js_json::stringify(value),
    });
    ComponentRunOutcome::ok("out", JsObject::new())
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's steps do with the same arguments.

    use super::*;
    use crate::components::ComponentRegistry;
    use crate::test_step_context::StepHarness;
    use serde_json::{json, Value};

    fn args(value: Value) -> JsObject {
        value.as_object().cloned().unwrap_or_default().into()
    }

    /// The port and values, or the error the run fails with.
    fn outcome(
        result: Result<ComponentRunOutcome, WorkflowError>,
    ) -> Result<(String, Value), String> {
        result
            .map(|outcome| (outcome.execute_port, outcome.return_values.into()))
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

    /// A step, its arguments and what it returns.
    #[tokio::test]
    async fn steps_hand_on_objects_with_their_keys_in_the_order_they_came_in(
    ) -> Result<(), WorkflowError> {
        let steps = [
            (
                "json-to-text",
                r#"{"json":{"type":"fired","alert":{"title":"CPU","host":"db1"},"id":1}}"#,
                r#"{"text":"{\"type\":\"fired\",\"alert\":{\"title\":\"CPU\",\"host\":\"db1\"},\"id\":1}"}"#,
            ),
            (
                "text-to-json",
                r#"{"text":"{\"type\":\"fired\",\"id\":1}"}"#,
                r#"{"json":{"type":"fired","id":1}}"#,
            ),
            (
                "merge-json",
                r#"{"json1":{"type":"fired","id":1},"json2":{"host":"db1","id":2,"at":3}}"#,
                r#"{"json":{"type":"fired","id":2,"host":"db1","at":3}}"#,
            ),
            (
                "for-each",
                r#"{"items":[{"name":"cpu","at":1}],"operation":"filter","filter-field":"name","filter-value":"cpu"}"#,
                r#"{"results":[{"name":"cpu","at":1}],"joined":"{\"name\":\"cpu\",\"at\":1}","count":1,"first":{"name":"cpu","at":1}}"#,
            ),
            (
                "transform-data",
                r#"{"input":{"type":"fired","id":1}}"#,
                r#"{"result":{"type":"fired","id":1},"matched":true}"#,
            ),
            (
                "javascript",
                r#"{"arguments":{"type":"fired","id":1},"code":"return { sent: args, keys: Object.keys(args) };"}"#,
                r#"{"returnValue":{"sent":{"type":"fired","id":1},"keys":["type","id"]}}"#,
            ),
        ];
        let registry = ComponentRegistry::new();
        let mut harness = StepHarness::new();
        for (step, given, expected) in steps {
            let given = js_json::parse(given).unwrap_or_default();
            let given = given.as_object().cloned().unwrap_or_default();
            let mut ctx = harness.context();
            let outcome = registry.execute(step, &given, &mut ctx).await?;
            assert_eq!(js_json::stringify(&outcome.return_values), expected);
        }
        Ok(())
    }

    #[test]
    fn json_to_text_writes_objects_lists_and_null() {
        assert_eq!(
            json_to_text(json!({ "json": { "b": 1, "a": [1, 2.5, null] } })),
            success(json!({ "text": "{\"a\":[1,2.5,null],\"b\":1}" }))
        );
        let as_written = r#"{"type":"fired","id":"evt_1","at":{"9":1,"10":2,"b":3,"a":[]}}"#;
        assert_eq!(
            json_to_text(json!({ "json": as_written })),
            success(json!({ "text": as_written }))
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
        assert_eq!(
            json_to_text(json!({ "json": "{ region: 'eu', // the first\n }" })),
            success(json!({ "text": "{\"region\":\"eu\"}" }))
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
        let mut logs = StepLog::default();
        let read = run_text_to_json(&args(json!({ "text": "{\"a\": {\"b\": 1}}" })), &mut logs);
        assert_eq!(
            outcome(read),
            success(json!({ "json": { "a": { "b": 1 } } }))
        );
        // As people write JSON by hand.
        let by_hand = json!({ "text": "{ region: 'eu', \"zones\": [1, 2,], }" });
        let read = run_text_to_json(&args(by_hand), &mut logs);
        assert_eq!(
            outcome(read),
            success(json!({ "json": { "region": "eu", "zones": [1, 2] } }))
        );
        assert!(logs.is_empty());
        for not_an_object in ["[1]", "null", "5", "{not json"] {
            let mut logs = StepLog::default();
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
            let mut logs = StepLog::default();
            let outcome = run_log(&args(value), &mut logs);
            assert_eq!(
                (outcome.execute_port.as_str(), outcome.return_values),
                ("out", JsObject::new().into())
            );
            assert_eq!(logs, ["Value: ", line]);
        }
    }
}
