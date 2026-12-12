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
