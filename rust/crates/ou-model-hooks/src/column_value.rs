//! What a value written to a column is once it is stored.

use serde_json::Value;

/// Node's `toStoredBoolean`: the switch PostgreSQL stores a value as - a boolean, 1 or 0, or a
/// literal it reads as one (`boolin`: true, yes, on, 1 and false, no, off, 0, and their
/// starts, in any case and with white space around them) - and `None` for a value it is not.
pub fn to_stored_boolean(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => {
            let number = number.as_f64()?;
            if number == 1.0 {
                Some(true)
            } else if number == 0.0 {
                Some(false)
            } else {
                None
            }
        }
        Value::String(text) => {
            let space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r');
            let text = text.trim_matches(space).to_lowercase();
            if text.is_empty() {
                None
            } else if text == "1" || text == "on" {
                Some(true)
            } else if text == "0" || text == "off" || text == "of" {
                Some(false)
            } else if ["true", "yes"].iter().any(|word| word.starts_with(&text)) {
                Some(true)
            } else if ["false", "no"].iter().any(|word| word.starts_with(&text)) {
                Some(false)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_stored_boolean_is_read_as_postgresql_reads_one() {
        for (value, expected) in [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (json!(1), Some(true)),
            (json!(0.0), Some(false)),
            (json!(2), None),
            (json!(" Yes\t"), Some(true)),
            (json!("t"), Some(true)),
            (json!("on"), Some(true)),
            (json!("1"), Some(true)),
            (json!("of"), Some(false)),
            (json!("OFF"), Some(false)),
            (json!("0"), Some(false)),
            (json!("n"), Some(false)),
            (json!("fal"), Some(false)),
            (json!("maybe"), None),
            (json!(" "), None),
            (json!("o"), None),
            (json!([true]), None),
        ] {
            assert_eq!(to_stored_boolean(Some(&value)), expected, "{value}");
        }
        assert_eq!(to_stored_boolean(None), None);
    }
}
