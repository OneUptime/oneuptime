//! The request body of an API monitor's step (`MonitorRequestBody`): text that is any JSON
//! value once its `{{...}}` are filled in, or text sent as it is written.

use crate::js;
use ou_config::placeholders::placeholders;
use serde_json::{Map, Value};

const BODY: &str = "requestBody";
const NOT_JSON: &str = "This API monitor's request body is not valid JSON. Use an object, an array or a single value such as a string or a number, or leave the body empty.";

/// A body with a value in the place of every `{{...}}`, which is legal wherever one stands: as
/// a value, inside a string and as a key. A `{{` whose line closes it nowhere is text.
fn with_placeholders_filled(body: &str) -> String {
    let mut filled = String::with_capacity(body.len());
    let mut from = 0;
    for placeholder in placeholders(body) {
        filled.push_str(&body[from..placeholder.start]);
        filled.push('1');
        from = placeholder.end;
    }
    filled.push_str(&body[from..]);
    filled
}

/// Whether a text is JSON, or the JSON5 a probe reads as well.
fn is_json(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok() || ou_config::json5::parse(text).is_ok()
}

/// A body written as a JSON value is kept as its text, which is what a probe sends
/// (`readWritten`).
pub(super) fn read_step(step: &mut Map<String, Value>) {
    let Some(body) = step.get_mut(BODY) else {
        return;
    };
    if body.is_null() || body.is_string() {
        return;
    }
    *body = Value::String(format!("{body:#}"));
}

/// Why a step's body could not be sent, or nothing when it can (`getUnreadableError`). Only an
/// API monitor sends one, and a text body is sent as it is written.
pub(super) fn step_problem(
    monitor_type: Option<&str>,
    step: &Map<String, Value>,
) -> Option<&'static str> {
    let is_text = step.get("requestBodyFormat").and_then(Value::as_str) == Some("text");
    if monitor_type != Some("API") || is_text {
        return None;
    }
    let body = step.get(BODY).and_then(Value::as_str)?;
    // A loop repeats its body a number of times only a run knows: its shape is not judged.
    let has_loop = body.contains("{{#each") || body.contains("{{/each}}");
    if js::trim(body).is_empty() || has_loop || is_json(&with_placeholders_filled(body)) {
        return None;
    }
    Some(NOT_JSON)
}
