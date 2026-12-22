//! The JavaScript conversions Node's `BaseAPI` applies to request values (`String(value)`,
//! `parseInt(text, 10)`, `Number(text)`), so a list reads the same `skip`, `limit` and
//! `countUpTo` from a request as Node does.

use serde_json::{Number, Value};

/// Whether `c` is white space to JavaScript (`ou_config::js::is_whitespace`).
pub(crate) fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `String(value)` for a JSON value (`ou_config::js::value_to_string`).
pub(crate) fn js_string(value: &Value) -> String {
    ou_config::js::value_to_string(value)
}

/// `Number.prototype.toString()` for a JSON number (JavaScript parses every JSON
/// number as IEEE-754 `f64`).
pub(crate) fn js_number_to_string(n: &Number) -> String {
    ou_config::js::number_to_string(n.as_f64().unwrap_or(f64::NAN))
}

/// `parseInt(text, 10)`, `None` for `NaN`, saturating at `i64`'s bounds.
pub(crate) fn js_parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// `Number(text)` (`ou_config::js::number`).
pub(crate) fn js_number(text: &str) -> f64 {
    ou_config::js::number(text)
}

/// `Number.isSafeInteger` (`ou_config::js::is_safe_integer`).
pub(crate) fn is_safe_integer(x: f64) -> bool {
    ou_config::js::is_safe_integer(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn string_of_a_value_is_what_javascript_makes_of_it() {
        // What `String(JSON.parse(text))` answers in Node, for each value.
        for (value, string) in [
            (json!(null), "null"),
            (json!(true), "true"),
            (json!(false), "false"),
            (json!(12), "12"),
            (json!(-12), "-12"),
            (
                json!(18_446_744_073_709_551_615_u64),
                "18446744073709552000",
            ),
            (json!(i64::MAX), "9223372036854776000"),
            (json!(i64::MIN), "-9223372036854776000"),
            (json!(12.5), "12.5"),
            (json!(5.0), "5"),
            (json!(-0.0), "0"),
            (json!(0.1), "0.1"),
            (json!(1e20), "100000000000000000000"),
            (json!(1e21), "1e+21"),
            (json!(-2.5e22), "-2.5e+22"),
            (json!(0.000_001), "0.000001"),
            (json!(1.5e-7), "1.5e-7"),
            (json!("text"), "text"),
            (json!([]), ""),
            (json!([5]), "5"),
            (json!([1, null, "a", [2, 3]]), "1,,a,2,3"),
            (json!({"a": 1}), "[object Object]"),
        ] {
            assert_eq!(js_string(&value), string, "{value}");
        }
    }

    #[test]
    fn parse_int_reads_what_javascript_reads() {
        // What `parseInt(text, 10)` answers in Node (`None` for NaN).
        for (text, parsed) in [
            ("12", Some(12)),
            ("  \t\n\u{a0}\u{feff}12", Some(12)),
            ("+12", Some(12)),
            ("-12", Some(-12)),
            ("-0", Some(0)),
            ("12abc", Some(12)),
            ("12.9", Some(12)),
            ("1e3", Some(1)),
            ("0x10", Some(0)),
            ("99999999999999999999", Some(i64::MAX)),
            ("-99999999999999999999", Some(-i64::MAX)),
            ("", None),
            ("abc", None),
            ("-", None),
            ("+-1", None),
            ("\u{85}12", None),
        ] {
            assert_eq!(js_parse_int(text), parsed, "{text:?}");
        }
    }

    #[test]
    fn number_reads_what_javascript_reads() {
        // What `Number(text)` answers in Node.
        for (text, number) in [
            ("", 0.0),
            ("   ", 0.0),
            (" 12 ", 12.0),
            ("+12", 12.0),
            ("-12", -12.0),
            ("12.0", 12.0),
            ("1e3", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("0x1F", 31.0),
            ("0X1f", 31.0),
            ("0o17", 15.0),
            ("0O17", 15.0),
            ("0b101", 5.0),
            ("0B101", 5.0),
            ("Infinity", f64::INFINITY),
            ("+Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(js_number(text), number, "{text:?}");
        }
        for text in [
            "abc", "12abc", "0x", "0x1G", "-0x10", "0b2", "inf", "infinity", "NaN", "nan", "1_000",
            "1e", ".", "+-1",
        ] {
            assert!(js_number(text).is_nan(), "{text:?}");
        }
    }

    #[test]
    fn a_safe_integer_is_whole_and_within_two_to_the_53() {
        assert!(is_safe_integer(1.0));
        assert!(is_safe_integer(-9_007_199_254_740_991.0));
        assert!(is_safe_integer(9_007_199_254_740_991.0));
        assert!(!is_safe_integer(9_007_199_254_740_992.0));
        assert!(!is_safe_integer(1.5));
        assert!(!is_safe_integer(f64::NAN));
        assert!(!is_safe_integer(f64::INFINITY));
    }
}
