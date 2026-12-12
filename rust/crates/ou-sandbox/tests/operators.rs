//! Operators and conversions, against Node running the same code as
//! `VMRunner` does. (JSON has no NaN or infinities: they come back null.)

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn operators_convert_their_operands_as_javascript_does() {
    let cases: [(&str, Value); 6] = [
        (
            "return [[1,2] + 1, ({}) + 'x', [1] + [2], 1 + null, 'a' + null, 1 + undefined, true + 1,
                     [] + [], String([1,[2,3]]), `${[1,2]}`, `${({a:1})}`];",
            json!(["1,21", "[object Object]x", "12", 1, "anull", null, 2, "", "1,2,3", "1,2", "[object Object]"]),
        ),
        (
            "return [4294967297 | 0, 2147483648 | 0, 1 << -1, -5 >> 1, 1 << 32, 5 & 3, 5 ^ 1, 2 ** 10,
                     (-8) % 3, 1 | NaN, 7 & Infinity, -1 >> 31, 1 << 31];",
            json!([1, -2147483648, -2147483648, -3, 1, 1, 4, 1024, -2, 1, 0, -1, -2147483648]),
        ),
        (
            "return [[2] > 1, '2' > 1, 'b' > 'a', null >= 0, undefined < 1, 'a' < 1, NaN < 1];",
            json!([true, true, true, true, false, false, false]),
        ),
        (
            "const a = [1,2];
             return ['length' in a, 1 in a, '01' in a, '' in a, 'k' in {k: 1}, 'f' in (() => 1)];",
            json!([true, true, false, false, true, false]),
        ),
        (
            "const f = () => 'r';
             return [1 && f(), 0 || f(), null ?? f(), 'l' && null, '' || 0, undefined ?? undefined];",
            json!(["r", "r", "r", null, 0, null]),
        ),
        (
            "return [Number('0x1f'), Number('0o17'), Number('0b101'), Number('0x'), Number('inf'),
                     Number('Infinity') === Infinity, Number('-Infinity') === -Infinity,
                     Number('+Infinity') === Infinity, Number('nan'), Number(' 12 '), Number('1e3'),
                     Number('.5'), Number('5.'), Number('1_0'), Number([]), Number([7]), Number([1,2]),
                     Number({}), [5] * 2, '3' * '4', Number('0X1F'), Number('0xZZ')];",
            json!([31, 15, 5, null, null, true, true, true, null, 12, 1000, 0.5, 5, null, 0, 7, null, null, 10, 12, 31, null]),
        ),
    ];
    for (code, expected) in cases {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
    }

    for (code, message) in [
        (
            "return 'a' in 'abc';",
            "Cannot use 'in' operator to search for 'a' in abc",
        ),
        (
            "return 'a' in null;",
            "Cannot use 'in' operator to search for 'a' in null",
        ),
        (
            "return 'x' in undefined;",
            "Cannot use 'in' operator to search for 'x' in undefined",
        ),
        (
            "return 'a' in 5;",
            "Cannot use 'in' operator to search for 'a' in 5",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
    }
}

#[tokio::test]
async fn spread_goes_over_what_for_of_goes_over() {
    let result = run("const f = (a, b, c) => [a, b, c];
         return [f(...[1, 2], 3), f(...'ab'), Math.max(...[1, 5, 3]), [...'ab'], [...[1, 2], 3],
                 [...Buffer.from('A')], {...{a: 1}, b: 2}, {...[1, 2]}, {...'ab'}, {...null}, {...5}];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([[1, 2, 3], ["a", "b", null], 5, ["a", "b"], [1, 2, 3], [65],
               {"a": 1, "b": 2}, {"0": 1, "1": 2}, {"0": "a", "1": "b"}, {}, {}])
    );
    for (code, message) in [
        ("return [...5];", "5 is not iterable"),
        ("const o = {a: 1}; return [...o];", "o is not iterable"),
        (
            "const f = (x) => x; return f(...5);",
            "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
    }
}
