//! Values read and written as JavaScript reads and writes them.

use chrono::{DateTime, Utc};
use ou_domain_platform::data_observability::js::{
    clamp_utf16, date_parse, decimal_column_text, decimal_column_value, is_falsy,
    is_js_white_space, js_string, js_trim, json_number, opt_to_ms, to_ms,
};
use serde_json::json;

#[test]
fn trim_drops_what_javascript_drops() {
    assert_eq!(js_trim("\u{FEFF}\t 07:00 \u{3000}\n"), "07:00");
    // U+0085 is no white space to JavaScript.
    assert_eq!(js_trim("\u{0085}07:00"), "\u{0085}07:00");
    for c in [
        '\u{000B}', '\u{000C}', '\u{00A0}', '\u{1680}', '\u{2005}', '\u{2028}', '\u{2029}',
        '\u{202F}', '\u{205F}', '\r',
    ] {
        assert!(is_js_white_space(c), "{c:?}");
    }
    assert!(!is_js_white_space('\u{200B}'));
}

#[test]
fn slice_counts_utf16_units_and_writes_a_half_character_as_u_fffd() {
    assert_eq!(clamp_utf16("orders", 10), "orders");
    assert_eq!(clamp_utf16("orders", 3), "ord");
    // An emoji is two units: cut after it, it is kept; cut through it, its
    // high surrogate goes on as U+FFFD.
    assert_eq!(clamp_utf16("ab😀c", 4), "ab😀");
    assert_eq!(clamp_utf16("ab😀c", 3), "ab\u{FFFD}");
    assert_eq!(clamp_utf16("é", 1), "é");
}

#[test]
fn a_decimal_column_reads_as_node_reads_it() {
    assert_eq!(decimal_column_value("0.50"), Some(0.5));
    assert_eq!(decimal_column_value("-1200"), Some(-1200.0));
    assert_eq!(decimal_column_value(" 3 "), Some(3.0));
    assert_eq!(decimal_column_value(""), None);
    assert_eq!(decimal_column_value("NaN"), None);
    assert_eq!(decimal_column_value("Infinity"), None);
    assert_eq!(decimal_column_value("-Infinity"), None);
    assert_eq!(decimal_column_value("x"), None);
    // Number(text), as JavaScript reads it.
    assert_eq!(decimal_column_value("0x1A"), Some(26.0));
    assert_eq!(decimal_column_value("inf"), None);
    assert_eq!(decimal_column_value("\u{FEFF}7\u{3000}"), Some(7.0));
    assert_eq!(decimal_column_value("7\u{0085}"), None);
}

#[test]
fn a_number_is_written_to_a_decimal_column_as_node_writes_it() {
    assert_eq!(decimal_column_text(-4.0).as_deref(), Some("-4"));
    assert_eq!(
        decimal_column_text(0.1 + 0.2).as_deref(),
        Some("0.30000000000000004")
    );
    assert_eq!(decimal_column_text(1e21).as_deref(), Some("1e+21"));
    assert_eq!(decimal_column_text(-0.0).as_deref(), Some("0"));
    assert_eq!(decimal_column_text(f64::NAN), None);
    assert_eq!(decimal_column_text(f64::INFINITY), None);
}

#[test]
fn json_numbers_are_written_as_json_stringify_writes_them() {
    assert_eq!(json_number(2.0).to_string(), "2");
    assert_eq!(json_number(-0.0).to_string(), "0");
    assert_eq!(json_number(0.17).to_string(), "0.17");
    // JSON.stringify writes 1e+300 where serde_json writes 1e300: ClickHouse
    // reads the one number from either.
    assert_eq!(json_number(1e300).as_f64(), Some(1e300));
    assert_eq!(json_number(f64::NAN), json!(null));
    assert_eq!(json_number(f64::NEG_INFINITY), json!(null));
}

#[test]
fn times_are_held_to_the_millisecond_as_node_holds_them() {
    let precise: DateTime<Utc> = DateTime::parse_from_rfc3339("2026-11-03T12:00:00.123456Z")
        .map(|moment| moment.with_timezone(&Utc))
        .unwrap_or_default();
    assert_eq!(to_ms(precise).to_rfc3339(), "2026-11-03T12:00:00.123+00:00");
    assert_eq!(opt_to_ms(Some(precise)), Some(to_ms(precise)));
    assert_eq!(opt_to_ms(None), None);
}

#[test]
fn date_parse_reads_what_node_reads() {
    assert_eq!(
        date_parse("2026-11-10T12:00:00.000Z"),
        Some(1_794_312_000_000)
    );
    assert_eq!(
        date_parse("Tue, 10 Nov 2026 12:00:00 GMT"),
        Some(1_794_312_000_000)
    );
    assert_eq!(date_parse("not a time"), None);
}

#[test]
fn string_and_falsiness_are_javascripts() {
    assert_eq!(js_string(&json!("ds1")), "ds1");
    assert_eq!(js_string(&json!(null)), "null");
    assert_eq!(js_string(&json!(true)), "true");
    assert_eq!(js_string(&json!(12)), "12");
    assert_eq!(js_string(&json!(1.0)), "1");
    assert_eq!(js_string(&json!(1.5)), "1.5");
    assert_eq!(js_string(&json!(0.000001)), "0.000001");
    assert_eq!(js_string(&json!(1e-7)), "1e-7");
    assert_eq!(js_string(&json!(1e21)), "1e+21");
    assert_eq!(js_string(&json!(u64::MAX)), "18446744073709552000");
    assert_eq!(js_string(&json!(["a", null, ["b", 2]])), "a,,b,2");
    assert_eq!(js_string(&json!({ "a": 1 })), "[object Object]");
    for falsy in [json!(null), json!(false), json!(0), json!(0.0), json!("")] {
        assert!(is_falsy(&falsy), "{falsy}");
    }
    for truthy in [json!(true), json!(1), json!("0"), json!([]), json!({})] {
        assert!(!is_falsy(&truthy), "{truthy}");
    }
}
