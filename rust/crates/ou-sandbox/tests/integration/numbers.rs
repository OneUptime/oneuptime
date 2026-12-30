//! Numbers become strings as JavaScript makes them (`Number::toString`): in
//! exponential notation from 1e21 and below 1e-6, and with the shortest
//! digits that read back as the number, an exact tie going to the even
//! digit. Every expectation here is what Node prints.

use ou_config::js_json::JsValue;
use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde_json::json;

#[tokio::test]
async fn numbers_print_as_javascript_prints_them() {
    let result = SandboxRunner::new()
        .run_code(
            "return [
                 1e21, 1e-7, 123456789012345680000, 1.5e-7, 0.000001, 1e308, 5e-324,
                 -1e21, 2 ** 63, 0.1 + 0.2, 100, 1.5, -0, 1e20, 123e-20, 2 ** 53 + 2, 1 / 3,
                 1114584122027411.25, 1114584122027411.75, -151795515398913.625,
             ].map(String);",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "1e+21",
            "1e-7",
            "123456789012345680000",
            "1.5e-7",
            "0.000001",
            "1e+308",
            "5e-324",
            "-1e+21",
            "9223372036854776000",
            "0.30000000000000004",
            "100",
            "1.5",
            "0",
            "100000000000000000000",
            "1.23e-18",
            "9007199254740994",
            "0.3333333333333333",
            "1114584122027411.2",
            "1114584122027411.8",
            "-151795515398913.62",
        ])
    );
}

#[tokio::test]
async fn templates_concatenation_joins_and_keys_print_numbers_the_same_way() {
    let result = SandboxRunner::new()
        .run_code(
            "const o = {};
             o[1e21] = 1;
             o[1e-7] = 2;
             return [`${1e21}`, '' + 1e-7, [1e21, 1e-7].join(), String([1e21]), Object.keys(o)];",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!(["1e+21", "1e-7", "1e+21,1e-7", "1e+21", ["1e+21", "1e-7"]])
    );
}

#[tokio::test]
async fn a_huge_number_returned_keeps_its_value() {
    // 2^63 is one past the last 64-bit integer: it was returned as 2^63 - 1.
    let result = SandboxRunner::new()
        .run_code("return [2 ** 63, -(2 ** 63)];", SandboxOptions::default())
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([9_223_372_036_854_775_808.0_f64, i64::MIN])
    );
}

#[tokio::test]
async fn printing_big_numbers_takes_a_few_characters_each() {
    // 1e308 printed in full is 309 characters: 20,000 of them joined made a
    // 6 MB string from an array holding under 1 MB.
    let result = SandboxRunner::new()
        .run_code(
            "const big = 'x'.repeat(20000).split('').map(() => 1e308);
             return big.join().length;",
            SandboxOptions {
                memory_limit_bytes: 4 * 1024 * 1024,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(result.return_value, json!(20_000 * 7 - 1));
}

#[tokio::test]
async fn math_rounds_compares_and_raises_as_javascript_does() {
    let result = SandboxRunner::new()
        .run_code(
            "return [
                 Math.round(-2.5), Math.round(2.5), 1 / Math.round(-0.5), Math.round(0.49999999999999994),
                 1 / Math.round(-0.4), Math.round(1.5), Math.round(-1.5), Math.round(4503599627370495.5),
                 Math.round(-4503599627370495.5), 1 / Math.round(-0),
                 Math.max(NaN, 1), Math.min(1, NaN), Math.max(), Math.min(), 1 / Math.max(-0, 0),
                 1 / Math.min(0, -0), Math.max('3', 2), Math.max(1, undefined), Math.min(null, 1),
                 Math.round(), Math.pow(1, NaN), Math.pow(-1, Infinity), Math.pow(1, Infinity), 1 ** NaN,
                 (-1) ** Infinity, Math.pow(NaN, 0), Math.pow(1, -Infinity), 2 ** 10, Math.pow(2, 0.5),
             ].map(String);",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "-2",
            "3",
            "-Infinity",
            "0",
            "-Infinity",
            "2",
            "-1",
            "4503599627370496",
            "-4503599627370495",
            "-Infinity",
            "NaN",
            "NaN",
            "-Infinity",
            "Infinity",
            "Infinity",
            "-Infinity",
            "3",
            "NaN",
            "0",
            "NaN",
            "NaN",
            "NaN",
            "NaN",
            "NaN",
            "NaN",
            "1",
            "NaN",
            "1024",
            "1.4142135623730951",
        ])
    );
}

#[tokio::test]
async fn math_random_has_the_digits_of_a_double() {
    // VMRunner's Math.random is V8's: 53 random bits, printing as some 17
    // digits. One of a million values never prints longer than 0.123456.
    let result = SandboxRunner::new()
        .run_code(
            "let long = 0;
             for (let i = 0; i < 20; i++) {
                 const x = Math.random();
                 if (x < 0 || x >= 1) return 'out of range: ' + x;
                 if (String(x).length > 10) long++;
             }
             return long;",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert!(
        matches!(result.return_value, JsValue::Number(long) if long > 0.0),
        "{result:?}"
    );
}
