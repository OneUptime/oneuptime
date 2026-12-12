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

fn refused(schema: serde_json::Value) -> String {
    parse_output_json_schema(&schema).err().unwrap_or_default()
}

#[test]
fn a_schema_is_read_as_parse_output_json_schema_reads_it() -> TestResult {
    assert_eq!(
        refused(serde_json::Value::Null),
        "Output JSON Schema is empty."
    );
    assert_eq!(refused(json!(" \u{feff} ")), "Output JSON Schema is empty.");
    // JSON text is read as the schema it holds.
    assert_eq!(
        parse_output_json_schema(&json!(" {\"type\": \"string\"}\n"))?,
        json!({"type": "string"})
    );
    let too_big = format!("Output JSON Schema exceeds the {MAX_OUTPUT_SCHEMA_BYTES} byte maximum.");
    assert_eq!(
        refused(json!("x".repeat(MAX_OUTPUT_SCHEMA_BYTES + 1))),
        too_big
    );
    assert_eq!(
        refused(json!({"type": "string", "description": "x".repeat(MAX_OUTPUT_SCHEMA_BYTES)})),
        too_big
    );
    assert!(refused(json!("{oops")).starts_with("Output JSON Schema must be valid JSON: "));
    assert_eq!(
        refused(json!([1])),
        "Output JSON Schema must be a JSON object."
    );
    assert_eq!(
        refused(json!("[1]")),
        "Output JSON Schema must be a JSON object."
    );
    Ok(())
}

#[test]
fn a_schema_is_checked_as_validate_schema_node_checks_it() -> TestResult {
    let cases = [
        (json!({"description": "no keywords"}), "$: schema must specify at least one JSON Schema keyword (such as \"type\", \"properties\", \"enum\", or \"anyOf\")."),
        (json!({"type": "bogus"}), "$.type: unsupported type \"bogus\"."),
        (json!({"type": ["string", "bogus"]}), "$.type: unsupported type entry \"bogus\"."),
        (json!({"type": ["string", 5]}), "$.type: unsupported type entry \"5\"."),
        (json!({"type": []}), "$.type: must be a supported type name or a non-empty array of type names."),
        (json!({"type": 5}), "$.type: must be a supported type name or a non-empty array of type names."),
        (json!({"nullable": "yes"}), "$.nullable: must be a boolean."),
        (json!({"required": ["a", ""]}), "$.required: must be an array of non-empty property names."),
        (json!({"required": "a"}), "$.required: must be an array of non-empty property names."),
        (json!({"properties": []}), "$.properties: must be an object mapping property names to sub-schemas."),
        (json!({"properties": {"a": {}, "b": 5}}), "$.properties.b: schema must be a JSON object."),
        (json!({"items": [{"type": "string"}, 5]}), "$.items[1]: schema must be a JSON object."),
        (json!({"items": 5}), "$.items: schema must be a JSON object."),
        (json!({"enum": []}), "$.enum: must be a non-empty array."),
        (json!({"enum": "a"}), "$.enum: must be a non-empty array."),
        (json!({"anyOf": []}), "$.anyOf: must be a non-empty array of sub-schemas."),
        (json!({"allOf": {"type": "string"}}), "$.allOf: must be a non-empty array of sub-schemas."),
        (json!({"oneOf": [{}, 5]}), "$.oneOf[1]: schema must be a JSON object."),
        (json!({"not": 5}), "$.not: schema must be a JSON object."),
        (json!({"pattern": 5}), "$.pattern: must be a string."),
        (json!({"pattern": "a".repeat(MAX_PATTERN_LENGTH + 1)}), "$.pattern: exceeds maximum length of 256 characters."),
        (json!({"minLength": -1}), "$.minLength: must be a non-negative integer."),
        (json!({"maxItems": 1.5}), "$.maxItems: must be a non-negative integer."),
        (json!({"maxProperties": "3"}), "$.maxProperties: must be a non-negative integer."),
        (json!({"minimum": "0"}), "$.minimum: must be a finite number."),
        (json!({"exclusiveMaximum": "x"}), "$.exclusiveMaximum: must be a finite number."),
        (json!({"multipleOf": 0}), "$.multipleOf: must be a positive finite number."),
        (json!({"multipleOf": "2"}), "$.multipleOf: must be a positive finite number."),
        (json!({"uniqueItems": "yes"}), "$.uniqueItems: must be a boolean."),
        (json!({"format": 5}), "$.format: must be a string."),
    ];
    for (schema, message) in cases {
        assert_eq!(refused(schema.clone()), message, "{schema}");
    }

    let mut deep = json!({"type": "string"});
    for _ in 0..=MAX_SCHEMA_DEPTH {
        deep = json!({ "items": deep });
    }
    let path = format!("${}", ".items".repeat(MAX_SCHEMA_DEPTH + 1));
    assert_eq!(
        refused(deep),
        format!("{path}: schema nesting exceeds maximum depth of 16.")
    );

    let rich = json!({
        "type": ["object", "null"],
        "nullable": true,
        "required": ["a"],
        "properties": {"a": {"type": "string", "pattern": "^a+$", "minLength": 1, "format": "email"}},
        "items": {"type": "number", "minimum": 0, "exclusiveMinimum": true, "maximum": 9, "multipleOf": 0.5},
        "enum": [{"a": "a"}],
        "anyOf": [{"type": "object"}],
        "oneOf": [{"type": "object"}],
        "allOf": [{"type": "object"}],
        "not": {"type": "string"},
        "uniqueItems": true,
        "additionalProperties": false
    });
    assert_eq!(parse_output_json_schema(&rich)?, rich);
    Ok(())
}
