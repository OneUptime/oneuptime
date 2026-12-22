use serde_json::{json, Map};

use super::{
    arg_number, find_matching_frames, json_number_as_f64, json_number_as_i64, json_number_as_u64,
    round_two, without_file_locations, TelemetryToolStores,
};

#[test]
fn telemetry_tool_helpers_cover_debug_parsing_file_stripping_and_frame_matching() {
    let stores = TelemetryToolStores {
        pool: None,
        db: None,
        clickhouse: None,
    };
    let dbg = format!("{stores:?}");
    assert!(dbg.contains("TelemetryToolStores"));
    assert!(dbg.contains("has_pool: false"));

    // arg_number with string numbers, blank string, and clamping
    let mut args = Map::new();
    args.insert("limit".to_string(), json!(" 42 "));
    assert_eq!(arg_number(&args, "limit", 10, 1, 100), 42);
    args.insert("limit".to_string(), json!("   "));
    assert_eq!(arg_number(&args, "limit", 10, 1, 100), 10);
    args.insert("limit".to_string(), json!("999"));
    assert_eq!(arg_number(&args, "limit", 10, 1, 100), 100);

    // without_file_locations removes paths and double-quoted literals
    let stripped =
        without_file_locations(r#"at processOrder ("src/orders.ts":42:7) in /app/x.ts:10"#);
    assert!(stripped.contains("processOrder"));
    assert!(!stripped.contains("src/orders.ts"));
    assert!(!stripped.contains("/app/x.ts:10"));
    // Unclosed quote exits cleanly
    assert!(without_file_locations(r#"at foo "unclosed"#).contains("foo"));

    // find_matching_frames: function-only (no paths) + path matching
    let stack = "Error: boom\n    at chargeCard (src/payments/charge.ts:44:5)\n    at handleCheckout (src/checkout.ts:12:3)";
    let fn_only = find_matching_frames(stack, &[], Some("chargeCard"));
    assert_eq!(fn_only.len(), 1);
    assert_eq!(fn_only[0].match_kind, "function");
    assert!(fn_only[0].path.is_none());

    let path_matched = find_matching_frames(
        stack,
        &["src/payments/charge.ts".to_string()],
        Some("chargeCard"),
    );
    assert_eq!(path_matched.len(), 1);
    assert_eq!(
        path_matched[0].path.as_deref(),
        Some("src/payments/charge.ts")
    );

    // JSON number parsers
    assert_eq!(json_number_as_u64(Some(&json!(15))), 15);
    assert_eq!(json_number_as_u64(Some(&json!(15.9))), 15);
    assert_eq!(json_number_as_u64(Some(&json!(" 27 "))), 27);
    assert_eq!(json_number_as_u64(None), 0);

    assert_eq!(json_number_as_f64(Some(&json!(" 3.5 "))), 3.5);
    assert_eq!(json_number_as_f64(None), 0.0);

    assert_eq!(json_number_as_i64(Some(&json!(-7))), -7);
    assert_eq!(json_number_as_i64(Some(&json!(12.8))), 12);
    assert_eq!(json_number_as_i64(Some(&json!(" -9 "))), -9);
    assert_eq!(json_number_as_i64(None), 0);

    assert_eq!(round_two(f64::NAN), 0.0);
    assert_eq!(round_two(1.236), 1.24);
}
