//! Numbers become strings as JavaScript makes them (`Number::toString`): in
//! exponential notation from 1e21 and below 1e-6, and with the shortest
//! digits that read back as the number, an exact tie going to the even
//! digit. Every expectation here is what Node prints.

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
