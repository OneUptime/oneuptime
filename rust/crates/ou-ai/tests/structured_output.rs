//! The structured-output helpers, compared with Node's
//! packages/Common/Utils/AI/StructuredOutput.ts where the port follows it.

use ou_ai::*;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn comments_and_trailing_commas_are_stripped_as_node_strips_them() -> TestResult {
    let strip = strip_json_comments_and_trailing_commas;
    // A line comment ends at \\r as well as \\n.
    assert_eq!(
        strip("{\"a\": 1, // note\r\"b\": 2,}"),
        "{\"a\": 1, \r\"b\": 2}"
    );
    // Block comments, an unclosed one to the end.
    assert_eq!(strip(r#"{"a": /* why */ 1}"#), r#"{"a":  1}"#);
    assert_eq!(strip(r#"{"a": 1 /* oops"#), r#"{"a": 1 "#);
    // Nothing inside a string is touched, escaped quotes included.
    assert_eq!(
        strip(r#"{"s": "a\"b // not, /* a */ comment,]",}"#),
        r#"{"s": "a\"b // not, /* a */ comment,]"}"#
    );
    // JavaScript's white space before the closing bracket.
    assert_eq!(strip("[1, 2,\u{feff}\n]"), "[1, 2\u{feff}\n]");
    let parsed: serde_json::Value = serde_json::from_str(&strip("{\"a\": 1, // note\r\"b\": 2,}"))?;
    assert_eq!(parsed, json!({"a": 1, "b": 2}));
    Ok(())
}

#[test]
fn structured_output_is_asked_for_and_repaired_in_node_words() -> TestResult {
    let schema = json!({"type": "object", "required": ["a"]});
    assert_eq!(
        build_structured_output_instructions(&schema),
        "# Structured Output Requirement\n\
         Your final response MUST be a single valid JSON value conforming strictly to this JSON Schema.\n\
         Return ONLY raw JSON with no markdown code fences, no preamble, and no trailing commentary.\n\
         {\n  \"required\": [\n    \"a\"\n  ],\n  \"type\": \"object\"\n}"
    );

    let errors: Vec<JsonSchemaValidationError> = (0..9)
        .map(|i| JsonSchemaValidationError {
            path: format!("$.f{i}"),
            message: "is wrong".to_string(),
        })
        .collect();
    let formatted = format_schema_validation_errors(&errors);
    // Only the first eight, joined by "; ".
    assert!(formatted.starts_with("$.f0: is wrong; $.f1: is wrong"));
    assert!(formatted.ends_with("$.f7: is wrong"));
    assert_eq!(
        format_schema_validation_errors(&[]),
        "Output did not match the configured JSON schema."
    );

    // The validation errors when there are any, else the error.
    let repair =
        build_structured_output_repair_prompt("ignored", &errors[..1], &json!({"type": "string"}));
    assert_eq!(
        repair,
        "Your previous response could not be accepted as valid structured JSON: $.f0: is wrong\n\
         Return ONLY a single valid JSON value that strictly satisfies the required JSON Schema, with no markdown code fences or extra text.\n\
         {\n  \"type\": \"string\"\n}"
    );
    let repair = build_structured_output_repair_prompt("no JSON found", &[], &json!({}));
    assert!(repair.starts_with(
        "Your previous response could not be accepted as valid structured JSON: no JSON found\n"
    ));
    assert!(repair.ends_with("\n{}"));
    Ok(())
}
