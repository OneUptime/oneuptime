//! The crate answers what Node.js answers to the requests of `Scripts/I18n/IntlSamples.js`:
//! every service, in 28 languages, with options drawn at random.

use ou_intl::{Error, ErrorKind, Formatter, Value};
use serde::Deserialize;
use serde_json::{json, Value as Json};

/// The first line names the versions of the Node.js that answered.
const SAMPLES: &str = include_str!("samples.jsonl");

#[derive(Deserialize)]
struct Sample {
    service: String,
    locale: String,
    options: Json,
    method: String,
    arguments: Vec<Json>,
    answer: Json,
}

fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(value) => Value::Bool(*value),
        Json::Number(number) => Value::Number(number.as_f64().unwrap_or(f64::NAN)),
        Json::String(text) => Value::Text(text.clone()),
        Json::Array(items) => Value::List(items.iter().map(value).collect()),
        Json::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(name, entry)| (name.clone(), value(entry)))
                .collect(),
        ),
    }
}

fn json_of(value: &Value) -> Json {
    match value {
        Value::Undefined | Value::Null => Json::Null,
        Value::Bool(value) => json!(value),
        Value::Number(number) => json!(number),
        Value::BigInt(text) | Value::Text(text) => json!(text),
        Value::List(items) => items.iter().map(json_of).collect(),
        Value::Object(entries) => entries
            .iter()
            .map(|(name, entry)| (name.clone(), json_of(entry)))
            .collect(),
    }
}

fn answer(sample: &Sample) -> Result<Json, Error> {
    let (locale, options) = (Value::Text(sample.locale.clone()), value(&sample.options));
    let formatter = Formatter::for_method(&sample.service, &locale, &options)
        .unwrap_or_else(|| Formatter::new(&sample.service, &locale, &options))?;
    let text = |at: usize| sample.arguments[at].as_str().unwrap_or_default();
    let no_answer = Error {
        kind: ErrorKind::Error,
        message: "no such method".to_string(),
    };
    match sample.method.as_str() {
        "compare" => {
            let order = formatter.compare(text(0), text(1)).ok_or(no_answer)?;
            // Written as Node.js writes it: 1, not 1.0.
            Ok(json!(order as i64))
        }
        "segment" => {
            let segments = formatter.segments(text(0)).ok_or(no_answer)?;
            Ok(segments.map(|segment| json!(segment.text)).collect())
        }
        method => {
            let arguments: Vec<Value> = sample.arguments.iter().map(value).collect();
            formatter
                .call(method, &arguments)
                .map(|answer| json_of(&answer))
        }
    }
}

#[test]
fn answers_what_nodejs_answers() -> Result<(), serde_json::Error> {
    let mut count = 0;
    let mut different = Vec::new();
    for line in SAMPLES.lines().skip(1) {
        let sample: Sample = serde_json::from_str(line)?;
        count += 1;
        let answer = match answer(&sample) {
            Ok(answer) => answer,
            Err(error) => json!(error.to_string()),
        };
        if answer != sample.answer {
            different.push(format!("{line}\n  here: {answer}"));
        }
    }
    assert!(count > 1500, "only {count} samples were read");
    assert!(
        different.is_empty(),
        "{} of {count} answers differ:\n{}",
        different.len(),
        different[..different.len().min(20)].join("\n")
    );
    Ok(())
}
