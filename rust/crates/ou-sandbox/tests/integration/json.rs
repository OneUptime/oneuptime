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

/// What `JSON.parse` failed with for each text, as `name: message`.
async fn parse_errors(texts: &str) -> serde_json::Value {
    let result = run(&format!(
        "return [{texts}].map((text) => {{
             try {{ JSON.parse(text); return 'parsed'; }}
             catch (e) {{ return e.name + ': ' + e.message; }}
         }});"
    ))
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    result.return_value.into()
}

#[tokio::test]
async fn parse_refuses_what_is_not_json_in_v8s_words() {
    let errors = parse_errors(
        r#"'', '{', '[1', '{"a"', '{"a":1', '"abc', '"a\u0001b"', '"\\x"', '"\\u12G4"',
           '-', '1e+', '1.e5', '01', '1 2', 'tru', 'undefined', '[1,]', '{"a":1,}',
           '"é" x', '"\\', '"\\é"', '"\\€"', 'tr"', 'nul1', 'tru}', '{"a":[1,{"b":}]}',
           '[1,2,\r\n3,\r4\n,\n5 x]'"#,
    )
    .await;
    assert_eq!(
        errors,
        json!([
            "SyntaxError: Unexpected end of JSON input",
            "SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)",
            "SyntaxError: Expected ',' or ']' after array element in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Expected ':' after property name in JSON at position 4 (line 1 column 5)",
            "SyntaxError: Expected ',' or '}' after property value in JSON at position 6 (line 1 column 7)",
            "SyntaxError: Unterminated string in JSON at position 4 (line 1 column 5)",
            "SyntaxError: Bad control character in string literal in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Bad escaped character in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Bad Unicode escape in JSON at position 5 (line 1 column 6)",
            "SyntaxError: No number after minus sign in JSON at position 1 (line 1 column 2)",
            "SyntaxError: Exponent part is missing a number in JSON at position 3 (line 1 column 4)",
            "SyntaxError: Unterminated fractional number in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Unexpected number in JSON at position 1 (line 1 column 2)",
            "SyntaxError: Unexpected non-whitespace character after JSON at position 2 (line 1 column 3)",
            "SyntaxError: Unexpected end of JSON input",
            "SyntaxError: \"undefined\" is not valid JSON",
            "SyntaxError: Unexpected token ']', \"[1,]\" is not valid JSON",
            "SyntaxError: Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
            "SyntaxError: Unexpected non-whitespace character after JSON at position 4 (line 1 column 5)",
            "SyntaxError: Unexpected end of JSON input",
            "SyntaxError: Bad escaped character in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Unexpected token '€', \"\"\\€\"\" is not valid JSON",
            "SyntaxError: Unexpected string in JSON at position 2 (line 1 column 3)",
            "SyntaxError: Unexpected number in JSON at position 3 (line 1 column 4)",
            "SyntaxError: Unexpected token '}', \"tru}\" is not valid JSON",
            "SyntaxError: Unexpected token '}', \"{\"a\":[1,{\"b\":}]}\" is not valid JSON",
            "SyntaxError: Expected ',' or ']' after array element in JSON at position 16 (line 5 column 3)",
        ])
    );
}

#[tokio::test]
async fn parse_quotes_the_text_around_an_unexpected_token_as_v8_does() {
    let errors = parse_errors(
        r#"'This is a long piece of text that is not JSON at all',
           '[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,]',
           '[1,2,3,4,5,6,7,8,9,10,:,11,12,13,14,15,16]',
           '{"name":"é😀","list":[1,2,3],"bad":x,"more":[4,5,6,7]}',
           '[1,😀x,2,3,4,5,6,7,8,9,10,11]'"#,
    )
    .await;
    // V8 quotes the first half of 😀 as the token; a Rust string cannot
    // hold half a character, so it is U+FFFD, as V8's prints.
    assert_eq!(
        errors,
        json!([
            "SyntaxError: Unexpected token 'T', \"This is a \"... is not valid JSON",
            "SyntaxError: Unexpected token ']', ...\",13,14,15,]\" is not valid JSON",
            "SyntaxError: Unexpected token ':', ...\",7,8,9,10,:,11,12,13\"... is not valid JSON",
            "SyntaxError: Unexpected token 'x', ...\",3],\"bad\":x,\"more\":[\"... is not valid JSON",
            "SyntaxError: Unexpected token '\u{fffd}', \"[1,😀x,2,3,4,\"... is not valid JSON",
        ])
    );
}

#[tokio::test]
async fn parse_reads_what_its_argument_writes_as_a_string() {
    let result = run("const read = (value) => {
             try { return JSON.parse(value); } catch (e) { return e.message; }
         };
         return [read(), read({}), read([1, 2]), read(null), read(123), read(true)];")
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "\"undefined\" is not valid JSON",
            "\"[object Object]\" is not valid JSON",
            "Unexpected non-whitespace character after JSON at position 1 (line 1 column 2)",
            null,
            123,
            true,
        ])
    );
}

#[tokio::test]
async fn parse_reads_values_as_v8_does() {
    let result = run(r#"const parsed = JSON.parse('[1.5e3, -0.0, 1e-400, 123456789012345678901234567890, 1e400]');
         return [
             parsed[0], 1 / parsed[1], parsed[2], parsed[3], parsed[4] === Infinity,
             JSON.parse('"\\uD83D\\uDE00 \\u00e9\\n\\/"'),
             JSON.parse('{"a":1,"a":2}'),
             JSON.parse('{"x"\t:\r\n [ true , false , null ] }'),
             JSON.parse('"\\ud800"').length,
         ];"#)
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    // A lone surrogate is U+FFFD here (V8 keeps it): one code unit either way.
    assert_eq!(
        result.return_value,
        json!([
            1500,
            null,
            0,
            1.2345678901234568e29,
            true,
            "😀 é\n/",
            { "a": 2 },
            { "x": [true, false, null] },
            1,
        ])
    );
}

#[tokio::test]
async fn parse_reads_values_nested_as_deep_as_a_variable_holds() {
    let code = |depth: usize| {
        format!(
            "const v = JSON.parse('['.repeat({depth}) + ']'.repeat({depth}));
             let d = 0;
             for (let x = v; Array.isArray(x); x = x[0]) d++;
             return d;"
        )
    };
    // serde_json stopped at 128 levels; V8 reads any depth, and a variable
    // here holds 1,000.
    for depth in [200, 1_000] {
        let result = run(&code(depth)).await;
        assert_eq!(result.script_error, None, "{result:?}");
        assert_eq!(result.return_value, json!(depth));
    }
    let result = run(&code(1_001)).await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Value nesting exceeds the maximum depth (1000)"),
        "{result:?}"
    );
}

#[tokio::test]
async fn parse_is_held_to_the_memory_the_run_has_left() {
    // Each `0,` is two bytes of text and a value slot of dozens of bytes:
    // a megabyte of text reads into tens of megabytes.
    let code = "const text = '[' + '0,'.repeat(500000) + '0]';
                return JSON.parse(text).length;";
    let options = SandboxOptions {
        memory_limit_bytes: 4 * 1024 * 1024,
        ..SandboxOptions::default()
    };
    let result = SandboxRunner::new().run_code(code, options).await;
    assert!(
        result
            .script_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Script memory limit exceeded")),
        "{result:?}"
    );
    assert!(result.peak_memory_bytes <= 4 * 1024 * 1024, "{result:?}");

    let result = run(code).await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(result.return_value, json!(500_001));
}

/// V8 quotes ten UTF-16 code units either side of a token it did not
/// expect, cutting an emoji in two where the window ends. The half it keeps
/// is a lone surrogate, which reaches anything reading the message as UTF-8
/// as one U+FFFD, as here. Every answer is VMRunner's, read so.
#[tokio::test]
async fn a_json_error_quotes_ten_units_either_side_cutting_what_they_split() {
    let emoji = "\u{1F600}";
    let cases = [
        (
            "'[\"aaa' + E + 'b'.repeat(5) + '\", x' + 'c'.repeat(30)",
            format!("...\"{emoji}bbbbb\", xccccccccc\"..."),
        ),
        (
            "'[\"aaa' + E + 'b'.repeat(6) + '\", x' + 'c'.repeat(30)",
            "...\"\u{fffd}bbbbbb\", xccccccccc\"...".to_string(),
        ),
        (
            "'[\"aaa' + E + 'b'.repeat(7) + '\", x' + 'c'.repeat(30)",
            "...\"bbbbbbb\", xccccccccc\"...".to_string(),
        ),
        (
            "'[1, x' + 'c'.repeat(7) + E + 'd'.repeat(30)",
            format!("\"[1, xccccccc{emoji}\"..."),
        ),
        (
            "'[1, x' + 'c'.repeat(8) + E + 'd'.repeat(30)",
            "\"[1, xcccccccc\u{fffd}\"...".to_string(),
        ),
        (
            "'[1, x' + 'c'.repeat(9) + E + 'd'.repeat(30)",
            "\"[1, xccccccccc\"...".to_string(),
        ),
        (
            "'[\"' + 'a'.repeat(12) + '\", x' + 'c'.repeat(7) + E + 'd'.repeat(30)",
            format!("...\"aaaaaaa\", xccccccc{emoji}\"..."),
        ),
        (
            "'[\"' + 'a'.repeat(12) + '\", x' + 'c'.repeat(8) + E + 'd'.repeat(30)",
            "...\"aaaaaaa\", xcccccccc\u{fffd}\"...".to_string(),
        ),
        (
            "'[\"' + 'a'.repeat(12) + '\", x' + 'c'.repeat(9) + E + 'd'.repeat(30)",
            "...\"aaaaaaa\", xccccccccc\"...".to_string(),
        ),
        (
            "'[\"' + 'a'.repeat(30) + '\", x' + 'c'.repeat(7) + E",
            format!("...\"aaaaaaa\", xccccccc{emoji}\""),
        ),
        (
            "'[\"' + 'a'.repeat(30) + '\", x' + 'c'.repeat(8) + E",
            "...\"aaaaaaa\", xcccccccc\u{fffd}\"...".to_string(),
        ),
        (
            "'[\"' + 'a'.repeat(30) + '\", x' + 'c'.repeat(9) + E",
            "...\"aaaaaaa\", xccccccccc\"...".to_string(),
        ),
    ];
    for (source, quoted) in cases {
        let result = run(&format!(
            "const E = '\\u{{1F600}}'; try {{ JSON.parse({source}); return 'parsed'; }} catch (e) {{ return e.message; }}"
        ))
        .await;
        assert_eq!(
            result.return_value,
            json!(format!("Unexpected token 'x', {quoted} is not valid JSON")),
            "{source}"
        );
    }
}
