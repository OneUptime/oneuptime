//! The port says what Node's `DatabaseQueryRedactor` said of every input its own tests fed it:
//! `fixtures/database.json` (written by Scripts/RustCodegen/GenerateOutputRedactionFixtures.js)
//! holds each call, its arguments as Node received them and what Node returned.

use ou_command_redaction::database::{
    looks_like_sql_statement, normalize_sql_text, redact_database_output,
    redact_database_query_text, redact_redis_command_arguments,
};
use ou_command_redaction::OutputRedaction;
use ou_resource_policy::AiResourceType;
use serde::Deserialize;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One call Node answered.
#[derive(Deserialize)]
struct Case {
    #[serde(rename = "fn")]
    function: String,
    args: Vec<Value>,
    out: Value,
}

/// A text argument as Node's functions read it: anything that is not a string is "" (Node's
/// `typeof text !== "string"` answer and the empty text's are the same).
fn text_argument(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// JavaScript's `Number.prototype.toString` for the numbers a fixture holds.
fn js_number(number: &serde_json::Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    if let Some(integer) = number.as_u64() {
        return integer.to_string();
    }
    let float = number.as_f64().unwrap_or(f64::NAN);
    if float == 0.0 {
        "0".to_string()
    } else if float.fract() == 0.0 && float.abs() < 1e21 {
        format!("{float:.0}")
    } else {
        float.to_string()
    }
}

/// JavaScript's `String(arg ?? "")`, how Node's `redactRedisCommandArguments` read an argument
/// that is not a string.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(js_string)
            .collect::<Vec<String>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn redaction_json(redaction: &OutputRedaction) -> Value {
    json!({ "text": redaction.text, "redactionCount": redaction.redaction_count })
}

/// The port's answer to a call, in the shape Node's answer has.
fn rust_answer(case: &Case) -> Value {
    let first = case.args.first();
    match case.function.as_str() {
        "normalizeSqlText" => redaction_json(&normalize_sql_text(&text_argument(first))),
        "redactDatabaseQueryText" => json!(redact_database_query_text(&text_argument(first))),
        "looksLikeSqlStatement" => json!(looks_like_sql_statement(&text_argument(first))),
        "redactRedisCommandArguments" => {
            // What is not a list is no arguments at all.
            let args: Vec<String> = first
                .and_then(Value::as_array)
                .map(|items| items.iter().map(js_string).collect())
                .unwrap_or_default();
            json!(redact_redis_command_arguments(&args))
        }
        "redactDatabaseOutput" => {
            // A missing request reads as an empty text, as Node's `!data` did.
            let request = first.and_then(Value::as_object);
            let field = |name: &str| request.and_then(|request| request.get(name));
            let resource_type = field("resourceType")
                .and_then(Value::as_str)
                .and_then(AiResourceType::parse)
                .unwrap_or(AiResourceType::DatabaseServer);
            let program = text_argument(field("program"));
            let text = text_argument(field("text"));
            redaction_json(&redact_database_output(resource_type, &program, &text))
        }
        other => json!({ "unknown function": other }),
    }
}

#[test]
fn database_redaction_answers_every_fixture_as_node_did() -> TestResult {
    let path = format!(
        "{}/tests/fixtures/database.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let cases: Vec<Case> = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let mut mismatches = Vec::new();
    for case in &cases {
        let rust = rust_answer(case);
        if rust != case.out {
            mismatches.push(format!(
                "{}({})\nnode: {}\nrust: {}",
                case.function,
                serde_json::to_string(&case.args)?,
                case.out,
                rust
            ));
        }
    }

    // Every function Node exports is held to its answers.
    for function in [
        "normalizeSqlText",
        "redactDatabaseQueryText",
        "looksLikeSqlStatement",
        "redactRedisCommandArguments",
        "redactDatabaseOutput",
    ] {
        assert!(
            cases.iter().any(|case| case.function == function),
            "{path} holds no {function} case"
        );
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} cases differ from Node. First ones:\n{}",
        mismatches.len(),
        cases.len(),
        mismatches
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<String>>()
            .join("\n---\n")
    );
    Ok(())
}
