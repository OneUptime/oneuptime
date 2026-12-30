//! Shared JSON, time, currency, and `PgService` query helpers consolidated across
//! `ou-domain-core` (`#16440` / `R2-T2-14`).

use ou_model_hooks::js;
use serde_json::{Map, Value};

/// Maximum exact integer magnitude representable in IEEE-754 double (`2^53 - 1`).
const JS_MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Builds a `PgService` column select map selecting every column in `columns`.
pub fn select_of<S: AsRef<str>>(columns: &[S]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| (column.as_ref().to_string(), Value::Bool(true)))
        .collect()
}

/// Reads an optional JSON string value, trimmed with JS whitespace semantics (`""` otherwise).
pub fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| js::trim(s).to_string())
        .unwrap_or_default()
}

/// Parses a finite `f64` from a JSON number or trimmed non-empty numeric string.
pub fn number_of(value: Option<&Value>) -> Option<f64> {
    let numeric = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => {
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    };
    numeric.filter(|n| n.is_finite())
}

/// Up to three names and how many more, for a sentence: "a", "a and b", "a, b and c", "a, b, c
/// and 2 more".
pub fn name_a_few<S: AsRef<str>>(names: &[S]) -> String {
    let named: Vec<&str> = names.iter().take(3).map(AsRef::as_ref).collect();
    let more = names.len().saturating_sub(named.len());
    if more > 0 {
        return format!("{} and {more} more", named.join(", "));
    }
    match named.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Formats an `f64` into JSON matching JavaScript's `JSON.stringify` (exact whole numbers within
/// `±(2^53 - 1)` emit as JSON integers; non-finite values emit `Value::Null`).
pub fn js_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= JS_MAX_SAFE_INTEGER {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// Same as [`js_number`], but coerces non-finite values (`NaN`, `±Inf`) to `0` (`parseFloat(...) || 0`).
pub fn js_number_or_zero(value: f64) -> Value {
    if !value.is_finite() {
        return Value::from(0);
    }
    js_number(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn select_of_and_read_text_handle_edge_cases() {
        assert_eq!(
            Value::Object(select_of(&["_id", "name"])),
            json!({ "_id": true, "name": true })
        );
        assert_eq!(read_text(Some(&json!("  hello\u{00A0} "))), "hello");
        assert_eq!(read_text(Some(&json!(42))), "");
        assert_eq!(read_text(None), "");
    }

    #[test]
    fn a_sentence_names_three_and_says_how_many_more() {
        assert_eq!(name_a_few::<&str>(&[]), "");
        assert_eq!(name_a_few(&["a"]), "a");
        assert_eq!(name_a_few(&["a", "b"]), "a and b");
        assert_eq!(name_a_few(&["a", "b", "c"]), "a, b and c");
        assert_eq!(name_a_few(&["a", "b", "c", "d", "e"]), "a, b, c and 2 more");
    }

    #[test]
    fn number_of_and_js_number_match_node_semantics() {
        assert_eq!(number_of(Some(&json!(12.5))), Some(12.5));
        assert_eq!(number_of(Some(&json!("  42.25 "))), Some(42.25));
        assert_eq!(number_of(Some(&json!("   "))), None);
        assert_eq!(number_of(Some(&json!("NaN"))), None);
        assert_eq!(number_of(Some(&json!("Infinity"))), None);
        assert_eq!(number_of(Some(&json!(true))), None);
        assert_eq!(number_of(None), None);

        assert_eq!(js_number(42.0), json!(42));
        assert_eq!(js_number(-0.0), json!(0));
        assert_eq!(js_number(3.5), json!(3.5));
        assert_eq!(js_number(f64::NAN), Value::Null);
        assert_eq!(js_number(f64::INFINITY), Value::Null);
        assert_eq!(js_number_or_zero(f64::NAN), json!(0));
        assert_eq!(js_number_or_zero(f64::NEG_INFINITY), json!(0));
        assert_eq!(js_number_or_zero(7.0), json!(7));
    }
}
