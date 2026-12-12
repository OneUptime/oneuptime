//! The global functions, against Node running the same code as `VMRunner`
//! does. (JSON has no NaN or infinities: they come back null.)

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn parse_int_and_parse_float_read_as_javascript_reads() {
    let result = run("return [parseInt('ff', 16), parseInt('0x1f'), parseInt('0X1F'), parseInt('12px'),
             parseInt('z', 36), parseInt('10', 2), parseInt('10', 1), parseInt('10', 37), parseInt(''),
             parseInt('-42'), parseInt('  7 '), parseInt('0x'), parseInt('1e3'), parseInt('9', 8),
             parseInt(15.99), parseInt('0x10', 16), parseInt('0x10', 10), parseInt('+5'), parseInt('-0x1A'),
             parseInt('12', 0), parseInt('12', undefined), parseInt('9007199254740993'), parseInt('  -  1'),
             parseInt('-'), parseInt(null), parseInt('Infinity'), parseInt('7', 4294967306),
             parseInt('11', -4294967294)];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            255,
            31,
            31,
            12,
            35,
            2,
            null,
            null,
            null,
            -42,
            7,
            null,
            1,
            null,
            15,
            16,
            0,
            5,
            -26,
            12,
            12,
            9007199254740992_u64,
            null,
            null,
            null,
            null,
            7,
            3
        ])
    );

    let result = run("return [parseFloat('3.14abc'), parseFloat('.5'), parseFloat('-1e3'), parseFloat('abc'),
             parseFloat('Infinity') === Infinity, parseFloat('-Infinityx') === -Infinity, parseFloat(' 2 '),
             parseFloat('5.'), parseFloat('.'), parseFloat('-.5e-2x'), parseFloat('1e'), parseFloat('1e+'),
             parseFloat('+3'), parseFloat('1.2.3'), parseFloat(''), parseFloat('e5'), parseFloat('0x10'),
             parseFloat([1.5])];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            3.14, 0.5, -1000, null, true, true, 2, 5, null, -0.005, 1, 1, 3, 1.2, null, null, 0,
            1.5
        ])
    );
}

#[tokio::test]
async fn uri_components_encode_and_decode_as_in_javascript() {
    let result = run(
        "return [encodeURIComponent('a b&c/é?=#+'), decodeURIComponent('a%20b%26%C3%A9'),
             encodeURIComponent(\"-_.!~*'()\"), decodeURIComponent('%41%42')];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            "a%20b%26c%2F%C3%A9%3F%3D%23%2B",
            "a b&\u{e9}",
            "-_.!~*'()",
            "AB"
        ])
    );
    for text in ["%", "%zz", "%C3%28", "abc%4", "%E0%A4%A"] {
        let result = run(&format!(
            "try {{ decodeURIComponent('{text}'); }} catch (e) {{ return [e.name, e.message]; }}"
        ))
        .await;
        assert_eq!(
            result.return_value,
            json!(["URIError", "URI malformed"]),
            "{text}"
        );
    }
}

#[tokio::test]
async fn conversions_of_the_global_functions() {
    let result = run("return [isNaN('x'), isNaN('1'), isNaN(NaN), isNaN(), isFinite('1'), isFinite(Infinity),
             isFinite('x'), isFinite(), Number('12'), Number(''), Number('x'), Number(true), Number(null),
             Number(undefined), Number(), String(12), String(null), String(), Boolean(''), Boolean('a'),
             Boolean()];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            true, false, true, true, true, false, false, false, 12, 0, null, 1, 0, null, 0, "12",
            "null", "", false, true, false
        ])
    );
}
