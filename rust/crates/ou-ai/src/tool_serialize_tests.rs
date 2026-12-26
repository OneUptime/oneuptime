use chrono::TimeZone;
use serde_json::{json, Map};

use super::*;

#[test]
fn tool_serialize_args_dates_and_payload_truncation_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(parse_node_uuid("12345678-1234-4123-8123-1234567890ab").is_some());
    assert!(parse_node_uuid("123456781234412381231234567890ab").is_none());
    assert!(parse_node_uuid("not-a-uuid").is_none());

    let mut args = Map::new();
    args.insert("str".to_string(), json!("  hello  "));
    args.insert("blank".to_string(), json!("   "));
    args.insert("num".to_string(), json!(42.9));
    args.insert("numStr".to_string(), json!("15"));
    args.insert("badNum".to_string(), json!("abc"));
    args.insert("boolT".to_string(), json!(true));
    args.insert("boolStrT".to_string(), json!("true"));
    args.insert("boolStrF".to_string(), json!("false"));
    args.insert("boolOther".to_string(), json!("yes"));

    assert_eq!(arg_string(&args, "str"), Some("hello"));
    assert_eq!(arg_string(&args, "blank"), None);
    assert_eq!(arg_number(&args, "num", 10, 1, 100), 42);
    assert_eq!(arg_number(&args, "numStr", 10, 1, 100), 15);
    assert_eq!(arg_number(&args, "badNum", 200, 1, 100), 100);
    assert_eq!(arg_number(&args, "missing", 0, 1, 100), 1);
    assert_eq!(arg_boolean(&args, "boolT"), Some(true));
    assert_eq!(arg_boolean(&args, "boolStrT"), Some(true));
    assert_eq!(arg_boolean(&args, "boolStrF"), Some(false));
    assert_eq!(arg_boolean(&args, "boolOther"), None);

    let now = Utc
        .with_ymd_and_hms(2026, 12, 18, 12, 0, 0)
        .single()
        .ok_or("bad date")?;
    assert_eq!(iso(now), "2026-12-18T12:00:00.000Z");
    assert!(parse_js_date("2026-12-18T12:00:00Z").is_some());
    assert!(parse_js_date("not-a-date").is_none());

    // arg_time_range default, clamped, invalid, and start >= end
    let default_tr = arg_time_range(&Map::new(), now, 2, 7)?;
    assert_eq!(default_tr.end - default_tr.start, Duration::hours(2));

    let mut bad_end = Map::new();
    bad_end.insert("endTime".to_string(), json!("nope"));
    assert!(arg_time_range(&bad_end, now, 1, 7).is_err());

    let mut inverted = Map::new();
    inverted.insert("startTime".to_string(), json!("2026-12-18T12:00:00Z"));
    inverted.insert("endTime".to_string(), json!("2026-12-18T11:00:00Z"));
    assert!(arg_time_range(&inverted, now, 1, 7).is_err());

    let mut old_start = Map::new();
    old_start.insert("startTime".to_string(), json!("2020-01-01T00:00:00Z"));
    let clamped = arg_time_range(&old_start, now, 1, 3)?;
    assert_eq!(clamped.start, now - Duration::days(3));

    // serialize_rows: empty, mixed value types, long field truncation, >MAX_ROWS, >MAX_PAYLOAD_BYTES
    let empty = serialize_rows::<&str>(&[], HIDE_ALL);
    assert_eq!(empty.text, "(no rows found)");
    assert!(!empty.is_truncated);

    let long_val = "word ".repeat(1000);
    let mixed_row: Row = vec![
        ("null", Value::Null),
        ("bool", json!(true)),
        ("int", json!(7)),
        ("float", json!(3.5)),
        ("obj", json!({"k": 1})),
        ("arr", json!([1, 2])),
        ("long", json!(long_val)),
    ];
    let mixed = serialize_rows(&[mixed_row], HIDE_ALL);
    assert!(mixed.is_truncated);
    assert!(mixed.text.contains("[truncated]"));
    assert!(mixed.text.contains("float=3.5"));

    let many_rows: Vec<Row> = (0..(MAX_ROWS + 5))
        .map(|i| vec![("idx", json!(i))])
        .collect();
    let many = serialize_rows(&many_rows, HIDE_ALL);
    assert!(many.is_truncated);
    assert!(many.text.contains("showing the first 50 of 55 rows"));

    let huge_rows: Vec<Row> = (0..30)
        .map(|_| vec![("body", json!("x".repeat(3500)))])
        .collect();
    let huge = serialize_rows(&huge_rows, HIDE_ALL);
    assert!(huge.is_truncated);
    assert!(huge.text.contains("[payload truncated]"));

    // serialize_text: empty, normal, oversized payload
    assert_eq!(serialize_text("", 0).text, "(no data found)");
    assert_eq!(serialize_text("hello", 1).text, "hello");
    let huge_text = serialize_text(&"z".repeat(MAX_PAYLOAD_BYTES + 100), 1);
    assert!(huge_text.is_truncated);
    assert!(huge_text.text.contains("[payload truncated]"));
    Ok(())
}
