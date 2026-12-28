//! String and template literals read their escapes as JavaScript does.
//! Every expectation here is what Node read.

use crate::words::without_place;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn escapes_write_what_javascript_writes() {
    let result = run(
        r"return ['\x41\x7a', 'a\bb', '\f\v', '\u{1F600}', '\uD83D\uDE00',
         '\u{41}\u{000062}', 'line\
continues', `t\x41\u{42}`, '\a\8\'', '\uD800x'.length];",
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    // A lone surrogate is U+FFFD here (V8 keeps it): one code unit either way.
    assert_eq!(
        result.return_value,
        json!([
            "Az",
            "a\u{8}b",
            "\u{c}\u{b}",
            "😀",
            "😀",
            "Ab",
            "linecontinues",
            "tAB",
            "a8'",
            2
        ])
    );
    // A backslash before CR LF joins the lines too.
    let result = run("return 'crlf\\\r\njoined';").await;
    assert_eq!(result.return_value, json!("crlfjoined"), "{result:?}");
}

#[tokio::test]
async fn a_malformed_escape_is_a_syntax_error_in_v8s_words() {
    for (literal, message) in [
        (r"'\x4'", "Invalid hexadecimal escape sequence"),
        (r"'\xZZ'", "Invalid hexadecimal escape sequence"),
        (r"'\u12'", "Invalid Unicode escape sequence"),
        (r"'\u{}'", "Invalid Unicode escape sequence"),
        (r"'\u{12'", "Invalid Unicode escape sequence"),
        (r"'\u{110000}'", "Undefined Unicode code-point"),
    ] {
        let result = run(&format!("return {literal};")).await;
        assert_eq!(
            without_place(result.script_error.as_deref()),
            Some(message),
            "{literal}"
        );
    }
}
