//! What Node.js answered for numbers, texts and dates (`node.json`).

use ou_js_values::date;
use ou_js_values::number::{number_to_js_string, string_to_number};
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

/// The pairs that Node.js gave under a name.
fn answers(name: &str) -> Result<Vec<(Value, Value)>, Box<dyn Error>> {
    let answers: Value = serde_json::from_str(include_str!("node.json"))?;
    Ok(serde_json::from_value(answers[name].clone())?)
}

/// A number, or the name of one that JSON does not have.
fn number(value: &Value) -> f64 {
    match value.as_str() {
        Some("-0") => -0.0,
        Some("Infinity") => f64::INFINITY,
        Some("-Infinity") => f64::NEG_INFINITY,
        Some(_) => f64::NAN,
        None => value.as_f64().unwrap_or(f64::NAN),
    }
}

#[test]
fn a_number_is_written_as_nodejs_writes_it() -> TestResult {
    let answers = answers("texts_of_numbers")?;
    assert!(answers.len() > 30);
    for (given, text) in &answers {
        assert_eq!(&Value::from(number_to_js_string(number(given))), text);
    }
    Ok(())
}

#[test]
fn a_text_is_the_number_that_nodejs_reads_in_it() -> TestResult {
    let answers = answers("numbers_of_texts")?;
    assert!(answers.len() > 30);
    for (text, wanted) in &answers {
        let read = string_to_number(text.as_str().unwrap_or_default());
        let wanted = number(wanted);
        assert!(
            read.to_bits() == wanted.to_bits() || (read.is_nan() && wanted.is_nan()),
            "{text}: {read}, not {wanted}"
        );
    }
    Ok(())
}

#[test]
fn a_text_is_the_date_that_nodejs_reads_in_it() -> TestResult {
    let answers = answers("dates")?;
    assert!(answers.len() > 20);
    for (text, wanted) in &answers {
        let time = date::parse(text.as_str().unwrap_or_default());
        let read = date::iso_string(time).map(|iso| {
            serde_json::json!([
                time,
                iso,
                date::display_string(time),
                date::utc_string(time)
            ])
        });
        let wanted = wanted.as_array().map(|wanted| {
            let time = wanted[0].as_f64();
            serde_json::json!([time, wanted[1], wanted[2], wanted[3]])
        });
        assert_eq!(read, wanted, "{text}");
    }
    Ok(())
}
