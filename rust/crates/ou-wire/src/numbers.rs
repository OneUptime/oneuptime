//! Numbers as JSON has them, of one kind: `10`, `10.0` and `1e1` are the same number, and a
//! JavaScript program, as Node was, reads them as the same. `serde_json` keeps the last two apart
//! from the first and answers that they are no whole number, so a body is read with these first.
//! Programs write them: Python's `600 / 60` is `10.0`.

use serde_json::{Number, Value};

/// The whole number `number` is, however it is written, and `None` for one with a fraction or
/// past what an `i64` holds.
pub fn whole_number(number: &Number) -> Option<i64> {
    /// 2^63: the first number an `i64` does not hold.
    const PAST_I64: f64 = 9_223_372_036_854_775_808.0;
    if let Some(whole) = number.as_i64() {
        return Some(whole);
    }
    let decimal = number.as_f64().filter(|_| number.is_f64())?;
    let is_whole = decimal.fract() == 0.0 && (-PAST_I64..PAST_I64).contains(&decimal);
    is_whole.then_some(decimal as i64)
}

/// Makes every number in `value` that is a whole one a whole number.
pub fn read_whole_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(whole) = whole_number(number) {
                *value = Value::from(whole);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(read_whole_numbers),
        Value::Object(fields) => fields.values_mut().for_each(read_whole_numbers),
        _ => {}
    }
}

/// `json` with each whole number in it written as one, and all else as it came: `{"a": 10.0}` is
/// `{"a": 10}`. `None` when it holds none written another way, as nearly every body does not.
/// What is no JSON stays as it is, for whoever reads it to refuse.
pub fn whole_numbers_in_json(json: &[u8]) -> Option<Vec<u8>> {
    let mut rewritten = Vec::new();
    // How much of `json` is in `rewritten`, with its numbers.
    let mut copied = 0;
    let mut at = 0;
    while at < json.len() {
        match json[at] {
            b'"' => at = past_string(json, at),
            b'-' | b'0'..=b'9' => {
                let is_part =
                    |byte: &u8| matches!(byte, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E');
                let digits = json[at..].iter().take_while(|byte| is_part(byte)).count();
                let end = at + digits;
                if let Some(whole) = whole_number_written_otherwise(&json[at..end]) {
                    rewritten.extend_from_slice(&json[copied..at]);
                    rewritten.extend_from_slice(whole.to_string().as_bytes());
                    copied = end;
                }
                at = end;
            }
            _ => at += 1,
        }
    }
    if copied == 0 {
        return None;
    }
    rewritten.extend_from_slice(&json[copied..]);
    Some(rewritten)
}

/// The first byte after the string that starts at `start`.
fn past_string(json: &[u8], start: usize) -> usize {
    let mut at = start + 1;
    while at < json.len() {
        match json[at] {
            b'"' => return at + 1,
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
    json.len()
}

/// The whole number a literal with a point or an exponent is, if it is one.
fn whole_number_written_otherwise(literal: &[u8]) -> Option<i64> {
    let is_written_otherwise = literal
        .iter()
        .any(|byte| matches!(byte, b'.' | b'e' | b'E'));
    let number = is_written_otherwise.then(|| serde_json::from_slice::<Number>(literal).ok());
    whole_number(&number??)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_whole_number_is_one_however_it_is_written() -> TestResult {
        for (written, whole) in [
            ("10", Some(10)),
            ("10.0", Some(10)),
            ("1e1", Some(10)),
            ("1E+2", Some(100)),
            ("-3.0", Some(-3)),
            ("-0.0", Some(0)),
            ("120e-1", Some(12)),
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775808.0", Some(i64::MIN)),
            ("10.5", None),
            ("1e-1", None),
            ("9223372036854775808", None),
            ("9223372036854775808.0", None),
            ("1e300", None),
        ] {
            let number: Number = serde_json::from_str(written)?;
            assert_eq!(whole_number(&number), whole, "{written}");
        }
        Ok(())
    }

    #[test]
    fn every_whole_number_in_a_value_is_read_as_one() -> TestResult {
        let mut value: Value = serde_json::from_str(
            r#"{"a": 1.0, "b": [2.0, {"c": 3e0}, 4.5], "d": "5.0", "e": 1e300, "f": 6}"#,
        )?;
        read_whole_numbers(&mut value);
        let read = json!({ "a": 1, "b": [2, { "c": 3 }, 4.5], "d": "5.0", "e": 1e300, "f": 6 });
        assert_eq!(value, read);
        Ok(())
    }

    #[test]
    fn a_body_keeps_every_byte_but_those_of_its_whole_numbers() {
        for (sent, read) in [
            (r#"{"a": 10.0}"#, r#"{"a": 10}"#),
            (
                r#"[1e1,-2.0 , 3.50, {"b":4.0,"a":5.0}]"#,
                r#"[10,-2 , 3.50, {"b":4,"a":5}]"#,
            ),
            ("7.0", "7"),
            // Text is left alone, whatever it holds.
            (
                r#"{"1.0": "2.0 \" 3.0", "é\\": 4.0}"#,
                r#"{"1.0": "2.0 \" 3.0", "é\\": 4}"#,
            ),
        ] {
            let rewritten = whole_numbers_in_json(sent.as_bytes());
            assert_eq!(rewritten.as_deref(), Some(read.as_bytes()), "{sent}");
        }
        for sent in [
            r#"{"a": 10, "b": 10.5, "c": "10.0", "d": 1e300, "e": true}"#,
            "",
            r#"{"a": 1.}"#,
            r#""1.0"#,
            r#""\"#,
        ] {
            assert_eq!(whole_numbers_in_json(sent.as_bytes()), None, "{sent}");
        }
    }
}
