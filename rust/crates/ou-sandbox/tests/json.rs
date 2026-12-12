//! `JSON.stringify` and `console.log` write JSON as Node writes it, and
//! never build more text than the run may hold: pretty-printing can make a
//! value's text far larger than the value, so the text is checked while it
//! is written, not after. Every expected text here is what Node's VMRunner
//! wrote.

use ou_sandbox::{SandboxOptions, SandboxRunner, MAX_LOG_MESSAGE_CHARACTERS};
use serde_json::json;

async fn run(code: &str) -> ou_sandbox::SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn stringify_indents_as_its_space_argument_says() {
    let result = run("return [
             JSON.stringify({ a: [1, { b: 2 }] }, null, 4),
             JSON.stringify({ a: 1 }, null, 0),
             JSON.stringify({ a: 1 }, null, '\\t'),
             JSON.stringify({ a: 1 }, null, true),
             JSON.stringify({ a: 1 }, null, 'abcdefghijklmnop'),
             JSON.stringify({ a: 1 }, null, 20),
             JSON.stringify([], null, 2),
             JSON.stringify({}, null, 2),
             JSON.stringify([[]], null, 2),
             JSON.stringify({ k: 'v' }, null, 2.9),
             JSON.stringify({ k: 'v' }, null, -3),
             JSON.stringify({ k: 'v' }, null, ''),
         ];")
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "{\n    \"a\": [\n        1,\n        {\n            \"b\": 2\n        }\n    ]\n}",
            "{\"a\":1}",
            "{\n\t\"a\": 1\n}",
            "{\"a\":1}",
            "{\nabcdefghij\"a\": 1\n}",
            "{\n          \"a\": 1\n}",
            "[]",
            "{}",
            "[\n  []\n]",
            "{\n  \"k\": \"v\"\n}",
            "{\"k\":\"v\"}",
            "{\"k\":\"v\"}",
        ])
    );
}

#[tokio::test]
async fn stringify_writes_strings_numbers_and_holes_as_node_does() {
    let result = run("return [
             JSON.stringify('a\"b\\\\c\\n\\t\\u0001\\u001f\\u2028é\\u0008\\u000c\\r'),
             JSON.stringify({ a: undefined, b: () => 1, c: [undefined, () => 1], d: null }),
             typeof JSON.stringify(undefined),
             typeof JSON.stringify(() => 1),
             JSON.stringify([1e21, 1e-7, 2 ** 63, -0, 1e400, 5e-324, NaN]),
         ];")
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "\"a\\\"b\\\\c\\n\\t\\u0001\\u001f\u{2028}é\\b\\f\\r\"",
            "{\"c\":[null,null],\"d\":null}",
            "undefined",
            "undefined",
            "[1e+21,1e-7,9223372036854776000,0,null,5e-324,null]",
        ])
    );
}

#[tokio::test]
async fn pretty_printing_is_held_to_the_memory_the_run_has_left() {
    // Nine hundred arrays in each other hold a few dozen kilobytes; printed
    // ten spaces a level, each line's indentation grows with its depth, to
    // some 8 MB of text.
    let code = |space: &str| {
        format!(
            "let v = [];
             for (let i = 0; i < 900; i++) {{ v = [v]; }}
             return JSON.stringify(v, null, {space}).length;"
        )
    };
    let options = || SandboxOptions {
        memory_limit_bytes: 4 * 1024 * 1024,
        ..SandboxOptions::default()
    };
    let compact = SandboxRunner::new().run_code(&code("0"), options()).await;
    assert_eq!(compact.script_error, None, "{compact:?}");
    assert_eq!(compact.return_value, json!(1802));

    let pretty = SandboxRunner::new().run_code(&code("10"), options()).await;
    assert!(
        pretty
            .script_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Script memory limit exceeded")),
        "{pretty:?}"
    );
    assert!(pretty.peak_memory_bytes <= 4 * 1024 * 1024, "{pretty:?}");
}

#[tokio::test]
async fn a_long_console_message_is_the_start_of_its_json() -> Result<(), String> {
    let result = run("const big = 'x'.repeat(100000).split('').map(() => 'yé');
         console.log(big);
         console.log('a', { b: 'c' }, [1, 2], new Date(0));
         return 1;")
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let [long, short] = result.log_messages.as_slice() else {
        return Err(format!("two messages expected: {result:?}"));
    };
    // Each element is 5 characters, 6 bytes; the message stops at 250,000
    // characters, as JSON.stringify(big).substring(0, 250000) does in Node.
    assert_eq!(long.encode_utf16().count(), MAX_LOG_MESSAGE_CHARACTERS);
    assert_eq!(long.len(), 300_000);
    assert!(long.starts_with("[\"yé\",\"yé\""), "{}", &long[..20]);
    assert!(
        long.ends_with("é\",\"yé\",\"yé\""),
        "{}",
        &long[long.len() - 20..]
    );
    assert_eq!(short, "a {\"b\":\"c\"} [1,2] \"1970-01-01T00:00:00.000Z\"");
    Ok(())
}
