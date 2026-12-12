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

fn errors(value: serde_json::Value, schema: serde_json::Value) -> Vec<(String, String)> {
    validate_against_json_schema(&value, &schema)
        .into_iter()
        .map(|e| (e.path, e.message))
        .collect()
}

fn one(path: &str, message: &str) -> Vec<(String, String)> {
    vec![(path.to_string(), message.to_string())]
}

#[test]
fn values_are_checked_as_validate_value_recursive_checks_them() -> TestResult {
    // Types, nullable, const and enum (all of them reported, as Node reports them).
    assert!(errors(json!(1), json!(true)).is_empty());
    assert!(errors(json!(null), json!({"type": "string", "nullable": true})).is_empty());
    assert_eq!(
        errors(json!("x"), json!({"type": ["number", "null"]})),
        one("$", "expected type number | null, got string")
    );
    assert_eq!(
        errors(json!(1), json!({"type": [5]})),
        one("$", "expected type 5, got number")
    );
    assert!(errors(json!(2.0), json!({"type": "integer"})).is_empty());
    assert!(errors(json!(true), json!({"type": "boolean"})).is_empty());
    assert_eq!(
        errors(json!(1), json!({"type": ["bogus"]})),
        one("$", "expected type bogus, got number")
    );
    assert_eq!(
        errors(json!(null), json!({"type": "string"})),
        one("$", "expected type string, got null")
    );
    assert_eq!(
        errors(json!([]), json!({"type": "string"})),
        one("$", "expected type string, got array")
    );
    assert_eq!(
        errors(json!({}), json!({"type": "string"})),
        one("$", "expected type string, got object")
    );
    assert_eq!(
        errors(json!(2.5), json!({"type": "integer"})),
        one("$", "expected type integer, got number")
    );
    assert!(errors(json!(1.0), json!({"const": 1})).is_empty());
    assert_eq!(
        errors(json!("b"), json!({"const": "a", "enum": ["c"]})),
        vec![
            ("$".to_string(), "expected constant value \"a\"".to_string()),
            (
                "$".to_string(),
                "expected one of [\"c\"], got \"b\"".to_string()
            ),
        ]
    );
    assert!(errors(json!({"k": [1, 2]}), json!({"enum": [{"k": [1, 2.0]}]})).is_empty());
    assert_eq!(
        errors(json!([1]), json!({"enum": [[1, 2]]})),
        one("$", "expected one of [[1,2]], got [1]")
    );
    assert_eq!(
        errors(
            json!({"a": 1}),
            json!({"enum": [{"a": 1, "b": 2}, {"b": 1}]})
        )
        .len(),
        1
    );

    // Strings count UTF-16 units, as JavaScript's length does.
    assert_eq!(
        errors(json!("héllo"), json!({"minLength": 6})),
        one("$", "string length 5 is less than minimum 6")
    );
    assert_eq!(
        errors(json!("😀"), json!({"maxLength": 1})),
        one("$", "string length 2 exceeds maximum 1")
    );
    assert!(errors(json!("abc"), json!({"minLength": 3, "maxLength": 3})).is_empty());

    // Numbers, with draft-4 boolean exclusive bounds.
    assert_eq!(
        errors(json!(5), json!({"minimum": 5, "exclusiveMinimum": true})),
        one("$", "number 5 must be greater than 5")
    );
    assert_eq!(
        errors(json!(4), json!({"minimum": 5})),
        one("$", "number 4 must be >= 5")
    );
    assert_eq!(
        errors(json!(5), json!({"maximum": 5, "exclusiveMaximum": true})),
        one("$", "number 5 must be less than 5")
    );
    assert_eq!(
        errors(json!(6.0), json!({"maximum": 5})),
        one("$", "number 6 must be <= 5")
    );
    assert_eq!(
        errors(json!(0), json!({"exclusiveMinimum": 0})),
        one("$", "number 0 must be greater than 0")
    );
    assert_eq!(
        errors(json!(10), json!({"exclusiveMaximum": 10})),
        one("$", "number 10 must be less than 10")
    );
    assert!(errors(
        json!(5),
        json!({"minimum": 5, "maximum": 5, "exclusiveMinimum": 4, "exclusiveMaximum": 6})
    )
    .is_empty());
    assert!(errors(json!(0.5), json!({"multipleOf": 0.25})).is_empty());
    assert_eq!(
        errors(json!(0.3), json!({"multipleOf": 0.25})),
        one("$", "number 0.3 must be a multiple of 0.25")
    );
    assert!(errors(json!(7), json!({"multipleOf": 0})).is_empty());

    // Arrays: counts, every duplicate, tuples and item schemas.
    assert_eq!(
        errors(json!([1]), json!({"minItems": 2})),
        one("$", "array length 1 is less than minItems 2")
    );
    assert_eq!(
        errors(json!([1, 2, 3]), json!({"maxItems": 2})),
        one("$", "array length 3 exceeds maxItems 2")
    );
    assert!(errors(
        json!([1, 2]),
        json!({"minItems": 2, "maxItems": 2, "uniqueItems": true})
    )
    .is_empty());
    assert_eq!(
        errors(json!([1, 2, 1.0, 2]), json!({"uniqueItems": true})),
        vec![
            (
                "$[2]".to_string(),
                "duplicate array item (matches index 0)".to_string()
            ),
            (
                "$[3]".to_string(),
                "duplicate array item (matches index 1)".to_string()
            ),
        ]
    );
    let tuple = json!({"items": [{"type": "string"}, {"type": "string"}]});
    assert_eq!(
        errors(json!(["a", 1, true]), tuple),
        one("$[1]", "expected type string, got number")
    );
    assert_eq!(
        errors(json!(["a", 1]), json!({"items": {"type": "string"}})),
        one("$[1]", "expected type string, got number")
    );

    // Objects.
    assert_eq!(
        errors(json!({}), json!({"minProperties": 1})),
        one("$", "object has 0 properties, minimum is 1")
    );
    assert_eq!(
        errors(json!({"a": 1, "b": 2}), json!({"maxProperties": 1})),
        one("$", "object has 2 properties, maximum is 1")
    );
    assert!(errors(
        json!({"a": 1}),
        json!({"minProperties": 1, "maxProperties": 1})
    )
    .is_empty());
    assert_eq!(
        errors(json!({"a": 1}), json!({"required": ["a", "b"]})),
        one("$.b", "required property is missing")
    );
    let typed = json!({"properties": {"a": {"type": "number"}, "b": {"type": "number"}}});
    assert_eq!(
        errors(json!({"a": "x"}), typed),
        one("$.a", "expected type number, got string")
    );
    let closed = json!({"properties": {"a": {}}, "additionalProperties": false});
    assert_eq!(
        errors(json!({"a": 1, "z": 2}), closed),
        one("$.z", "additional property is not allowed")
    );
    let open = json!({"additionalProperties": {"type": "number"}});
    assert_eq!(
        errors(json!({"z": "s"}), open),
        one("$.z", "expected type number, got string")
    );
    assert!(errors(json!({"z": "s"}), json!({"additionalProperties": true})).is_empty());

    // Combinators.
    assert_eq!(
        errors(json!(5), json!({"allOf": [{"minimum": 6}, {"maximum": 4}]})).len(),
        2
    );
    let any_of = json!({"anyOf": [{"type": "string"}, {"type": "number"}]});
    assert!(errors(json!(1), any_of.clone()).is_empty());
    assert_eq!(
        errors(json!(true), any_of),
        one("$", "value did not match any schema in anyOf")
    );
    let one_of = json!({"oneOf": [{"type": "integer"}, {"type": "number"}]});
    assert_eq!(
        errors(json!(1), one_of.clone()),
        one(
            "$",
            "value must match exactly one schema in oneOf (matched 2)"
        )
    );
    assert!(errors(json!(1.5), one_of).is_empty());
    assert_eq!(
        errors(json!(null), json!({"not": {"type": "null"}})),
        one("$", "value must not match the schema in not")
    );
    assert!(errors(json!(1), json!({"not": {"type": "null"}})).is_empty());
    assert!(errors(json!(null), json!({"not": true})).is_empty());
    Ok(())
}

#[test]
fn validation_stops_at_its_depth_and_error_limits() -> TestResult {
    let mut value = json!(1);
    let mut schema = json!({});
    for _ in 0..=MAX_VALIDATION_DEPTH + 1 {
        value = json!([value]);
        schema = json!({ "items": schema });
    }
    let path = format!("${}", "[0]".repeat(MAX_VALIDATION_DEPTH + 1));
    assert_eq!(
        errors(value, schema),
        one(&path, "value nesting exceeds maximum depth of 32")
    );

    let many: serde_json::Map<String, serde_json::Value> =
        (0..25).map(|i| (format!("k{i:02}"), json!(i))).collect();
    let found = errors(
        serde_json::Value::Object(many.clone()),
        json!({"additionalProperties": false}),
    );
    assert_eq!(found.len(), MAX_VALIDATION_ERRORS);
    let found = errors(
        serde_json::Value::Object(many),
        json!({"additionalProperties": {"type": "string"}}),
    );
    assert_eq!(found.len(), MAX_VALIDATION_ERRORS);
    Ok(())
}

fn found(text: &str) -> Result<(serde_json::Value, JsonExtractionMethod), String> {
    extract_json_from_text(text).map(|e| (e.value, e.method))
}

#[test]
fn json_is_found_in_an_answer_as_extract_json_from_text_finds_it() -> TestResult {
    use JsonExtractionMethod::{Direct, Embedded, Fenced, Repaired};
    assert_eq!(
        found(" \n"),
        Err("Response was empty; expected JSON.".to_string())
    );
    assert_eq!(
        found("no json"),
        Err("Response did not contain valid JSON.".to_string())
    );
    let direct = extract_json_from_text(" [1, 2]\n")?;
    assert_eq!(
        (direct.value, direct.method, direct.raw.as_str()),
        (json!([1, 2]), Direct, "[1, 2]")
    );

    // Fenced blocks: json-tagged first, then untagged, then other languages.
    assert_eq!(
        found("Here:\n```json\n{\"a\": 1}\n```")?,
        (json!({"a": 1}), Fenced)
    );
    let fences = "```python\n[3]\n```\n```\n[2]\n```\n```JSON\n[1]\n```";
    assert_eq!(found(fences)?, (json!([1]), Fenced));
    assert_eq!(
        found("```\n[2]\n```\n```sh\n[3]\n```")?,
        (json!([2]), Fenced)
    );
    assert_eq!(
        found("```sh\n[3]\n```\nand ```json\n \n```")?,
        (json!([3]), Fenced)
    );
    assert_eq!(
        found("```json  \r\n{\"c\": 3}\r\n```")?,
        (json!({"c": 3}), Fenced)
    );
    assert_eq!(found("````\n[6]\n```")?, (json!([6]), Fenced));
    // A fence needs a new line after its language, and a closing fence.
    assert_eq!(found("```json {\"d\": 4}```")?, (json!({"d": 4}), Embedded));
    assert_eq!(found("```json\n{\"e\": 5}")?, (json!({"e": 5}), Embedded));

    // Embedded spans close on their own bracket, past brackets in strings.
    assert_eq!(found("x {\"a\": [1} y [2]")?, (json!([2]), Embedded));
    assert_eq!(
        found("see {\"a\": {\"b\": [1]}} here")?,
        (json!({"a": {"b": [1]}}), Embedded)
    );
    assert_eq!(
        found("say {\"q\": \"a\\\"}b\"} end")?,
        (json!({"q": "a\"}b"}), Embedded)
    );
    // At most 16 spans are looked at.
    assert!(found(&format!("{}[1]", "[a] ".repeat(16))).is_err());
    assert_eq!(
        found(&format!("{}[1]", "[a] ".repeat(15)))?,
        (json!([1]), Embedded)
    );

    // Repaired only when nothing parses as it is.
    let repaired = extract_json_from_text("{\"a\": 1,}")?;
    assert_eq!(
        (repaired.value, repaired.method, repaired.raw.as_str()),
        (json!({"a": 1}), Repaired, "{\"a\": 1}")
    );
    Ok(())
}

#[test]
fn structured_output_is_the_first_candidate_matching_the_schema() -> TestResult {
    let schema = json!({"type": "object", "required": ["severity"], "properties": {"severity": {"type": "string"}}});
    let empty = parse_and_validate_structured_output(" ", &schema).err();
    assert_eq!(
        empty.map(|f| (f.error, f.validation_errors.len())),
        Some((
            "AI response was empty; expected JSON matching the output schema.".to_string(),
            0
        ))
    );
    let text = "```json\n{\"severity\": 1}\n```\nor {\"severity\": \"high\"}";
    let matched = parse_and_validate_structured_output(text, &schema).map_err(|f| f.error)?;
    assert_eq!(matched.value, json!({"severity": "high"}));
    assert_eq!(matched.method, JsonExtractionMethod::Embedded);
    assert_eq!(matched.formatted_json, "{\n  \"severity\": \"high\"\n}");
    let repaired = parse_and_validate_structured_output("{\"severity\": \"low\",}", &schema)
        .map_err(|f| f.error)?;
    assert_eq!(repaired.method, JsonExtractionMethod::Repaired);

    let failure = parse_and_validate_structured_output("{\"severity\": 1}", &schema).err();
    assert_eq!(
        failure.map(|f| (f.error, f.validation_errors.len())),
        Some((
            "AI structured output failed JSON Schema validation: $.severity: expected type string, got number".to_string(),
            1
        ))
    );
    let nothing = parse_and_validate_structured_output("nothing", &schema).err();
    assert_eq!(
        nothing.map(|f| f.error),
        Some("AI response did not contain valid JSON matching the output schema.".to_string())
    );
    Ok(())
}
