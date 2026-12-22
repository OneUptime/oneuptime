use serde_json::{json, Value};

use super::{serialize_rows, serialize_text, Row, MAX_FIELD_LENGTH, MAX_PAYLOAD_BYTES, MAX_ROWS};
use crate::redaction::RedactionOptions;

#[test]
fn feature_flag_format_serialize_rows_and_text_cover_all_types_and_truncation_caps() {
    let opts = RedactionOptions::default();

    // Empty rows
    let empty = serialize_rows(&[], opts);
    assert_eq!(empty.text, "(no rows found)");
    assert!(!empty.is_truncated);

    // Every JSON value type + field length cap
    let row: Row = vec![
        ("null_v", Value::Null),
        ("bool_v", json!(true)),
        ("int_v", json!(42)),
        ("flt_v", json!(1.5)),
        ("arr_v", json!([1, 2])),
        ("obj_v", json!({"k": "v"})),
        ("long_v", json!("hello ".repeat(MAX_FIELD_LENGTH / 4))),
    ];
    let one = serialize_rows(&[row], opts);
    assert!(one.is_truncated);
    assert!(one.text.contains("bool_v=true"));
    assert!(one.text.contains("int_v=42"));
    assert!(one.text.contains("flt_v=1.5"));
    assert!(one.text.contains("arr_v=[1,2]"));
    assert!(one.text.contains("… [truncated]"));

    // Exceed both MAX_ROWS and MAX_PAYLOAD_BYTES
    let big_text = "word ".repeat(500);
    let many: Vec<Row> = (0..MAX_ROWS + 4)
        .map(|_| vec![("flag", json!(big_text.clone()))])
        .collect();
    let capped = serialize_rows(&many, opts);
    assert!(capped.is_truncated);
    assert!(capped.text.contains("[payload truncated]"));
    assert!(capped.text.contains("showing the first"));

    // serialize_text: empty, normal, and payload-truncated
    let t_empty = serialize_text("", 0);
    assert_eq!(t_empty.text, "(no data found)");
    let t_big = serialize_text(&"alpha ".repeat(MAX_PAYLOAD_BYTES / 3), 1);
    assert!(t_big.is_truncated);
    assert!(t_big.text.contains("[payload truncated]"));
}
