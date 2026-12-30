//! Prototype-pollution and unsafe-key sanitization matching
//! `packages/Common/Types/JSONFunctions.ts` (`nestJson`, `flattenObject`, and
//! `deserializeObject`).

use serde_json::{Map, Value};

/// Unsafe object path segments rejected during path nesting/flattening.
pub const UNSAFE_PATH_SEGMENTS: &[&str] = &["__proto__", "prototype", "constructor"];

/// Returns `true` if `segment` is `__proto__`, `prototype`, or `constructor`.
pub fn is_unsafe_path_segment(segment: &str) -> bool {
    UNSAFE_PATH_SEGMENTS.contains(&segment)
}

fn is_object_or_array(value: &Value) -> bool {
    matches!(value, Value::Object(_) | Value::Array(_))
}

/// Recursively copies a JSON value while dropping any object/array stored at an
/// unsafe key (`__proto__`, `prototype`, `constructor`), preserving primitives.
pub fn copy_safe_json_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(copy_safe_json_value).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if is_unsafe_path_segment(k) && is_object_or_array(v) {
                    continue;
                }
                out.insert(k.clone(), copy_safe_json_value(v));
            }
            Value::Object(out)
        }
        primitive => primitive.clone(),
    }
}

/// Flattens nested JSON objects into dot-separated keys, skipping unsafe paths.
pub fn flatten_object(obj: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    flatten_into(obj, "", &mut out);
    out
}

fn flatten_into(obj: &Map<String, Value>, prefix: &str, out: &mut Map<String, Value>) {
    for (k, v) in obj {
        let full_key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if is_unsafe_path_segment(k) && is_object_or_array(v) {
            continue;
        }
        match v {
            Value::Object(child) if !child.is_empty() => flatten_into(child, &full_key, out),
            other => {
                out.insert(full_key, other.clone());
            }
        }
    }
}

/// Whether `JSONFunctions.deserializeObject` keeps a field:
/// - At root (`is_nested == false`): drops `"__proto__"` unconditionally.
/// - At nested depth (`is_nested == true`): keeps `"__proto__"` ONLY if its value
///   is a string, number, or boolean; drops objects, arrays, and nulls.
pub(crate) fn is_wire_key_kept(key: &str, value: &Value, is_nested: bool) -> bool {
    key != "__proto__"
        || is_nested && matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}
