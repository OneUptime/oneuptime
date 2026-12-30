use serde_json::{json, Value};

use super::{
    RedactionOptions, ToolResultSerializer, MAX_SERIALIZER_FIELD_LENGTH,
    MAX_SERIALIZER_PAYLOAD_BYTES, MAX_SERIALIZER_ROWS,
};

#[test]
fn truncate_to_bytes_and_truncate_field_respect_utf8_boundaries_and_limits() {
    assert_eq!(ToolResultSerializer::truncate_to_bytes("abc", 10), "abc");
    // 'é' is 2 bytes; cutting at byte 2 backs up to byte 1.
    assert_eq!(ToolResultSerializer::truncate_to_bytes("aéb", 2), "a");
    // '😀' is 4 bytes; cutting at byte 3 backs up to byte 0.
    assert_eq!(ToolResultSerializer::truncate_to_bytes("😀x", 3), "");

    let (short, cut) = ToolResultSerializer::truncate_field("hello");
    assert_eq!(short, "hello");
    assert!(!cut);

    let big = "x".repeat(MAX_SERIALIZER_FIELD_LENGTH + 50);
    let (trimmed, cut) = ToolResultSerializer::truncate_field(&big);
    assert!(cut);
    assert!(trimmed.ends_with("… [truncated]"));
}

#[test]
fn serialize_rows_handles_empty_all_types_field_cap_row_cap_and_payload_byte_cap() {
    let opts = RedactionOptions::default();

    let empty = ToolResultSerializer::serialize_rows(&[], None, opts);
    assert_eq!(empty.text, "(no rows found)");
    assert!(!empty.is_truncated);

    // Exercise every JSON value variant in serialize_value.
    let typed_row = vec![
        ("null_f".to_string(), Value::Null),
        ("bool_f".to_string(), json!(true)),
        ("num_f".to_string(), json!(42)),
        ("arr_f".to_string(), json!([1, 2])),
        ("obj_f".to_string(), json!({"a": 1})),
        (
            "big_f".to_string(),
            json!("z".repeat(MAX_SERIALIZER_FIELD_LENGTH + 20)),
        ),
    ];
    let typed = ToolResultSerializer::serialize_rows(&[typed_row], Some(1), opts);
    assert!(typed.is_truncated);
    assert!(typed.text.contains("bool_f=true"));
    assert!(typed.text.contains("num_f=42"));
    assert!(typed.text.contains("arr_f=[1,2]"));
    assert!(typed.text.contains("… [truncated]"));

    // Exceed both MAX_SERIALIZER_ROWS and MAX_SERIALIZER_PAYLOAD_BYTES.
    let chunk = "hello world ".repeat(250);
    let many_rows: Vec<Vec<(String, Value)>> = (0..MAX_SERIALIZER_ROWS + 5)
        .map(|i| vec![("msg".to_string(), json!(format!("row-{i} {chunk}")))])
        .collect();
    let capped = ToolResultSerializer::serialize_rows(&many_rows, Some(100), opts);
    assert!(capped.is_truncated);
    assert!(capped.text.contains("… [payload truncated]"));
    assert!(capped.text.contains("showing the first"));
    assert!(capped.bytes <= MAX_SERIALIZER_PAYLOAD_BYTES + 256);
}
