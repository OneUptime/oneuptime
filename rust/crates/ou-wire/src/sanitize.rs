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

fn contains_unsafe_path(segments: &[&str], terminal_value: &Value) -> bool {
    for (idx, seg) in segments.iter().enumerate() {
        if is_unsafe_path_segment(seg)
            && (idx + 1 < segments.len() || is_object_or_array(terminal_value))
        {
            return true;
        }
    }
    false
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

/// Converts dotted keys into nested JSON objects with exact parity to
/// `JSONFunctions.nestJson` (dropping unsafe intermediate segments and
/// object/array terminal values under unsafe keys, while keeping primitive
/// terminal values).
pub fn nest_json(flat: &Map<String, Value>) -> Map<String, Value> {
    let mut root = Map::new();

    for (raw_key, value) in flat {
        let segments: Vec<&str> = raw_key.split('.').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() || contains_unsafe_path(&segments, value) {
            continue;
        }

        let safe_val = copy_safe_json_value(value);
        insert_nested(&mut root, &segments, safe_val);
    }

    root
}

fn insert_nested(current: &mut Map<String, Value>, segments: &[&str], value: Value) {
    if let [last] = segments {
        current.insert((*last).to_string(), value);
        return;
    }

    let head = segments[0];
    let tail = &segments[1..];
    if !matches!(current.get(head), Some(Value::Object(_))) {
        current.insert(head.to_string(), Value::Object(Map::new()));
    }
    if let Some(Value::Object(child)) = current.get_mut(head) {
        insert_nested(child, tail, value);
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

/// Applies `JSONFunctions.deserializeObject` `__proto__` filtering rules:
/// - At root (`is_nested == false`): drops `"__proto__"` unconditionally.
/// - At nested depth (`is_nested == true`): keeps `"__proto__"` ONLY if its value
///   is a string, number, or boolean; drops objects, arrays, and nulls.
pub fn sanitize_wire_object_keys(obj: &Map<String, Value>, is_nested: bool) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in obj {
        if k == "__proto__" {
            let keep =
                is_nested && matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_));
            if !keep {
                continue;
            }
        }
        out.insert(k.clone(), v.clone());
    }
    out
}
