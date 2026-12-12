//! String and array methods, against Node running the same code as
//! `VMRunner` does.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

async fn returns(code: &str, expected: Value) {
    let result = run(code).await;
    assert_eq!(result.script_error, None, "{code}");
    assert_eq!(result.return_value, expected, "{code}");
}

#[tokio::test]
async fn string_methods_take_the_arguments_javascript_gives_them() {
    returns(
        "const s = '  Hello World  '; return [s.trim(), s.trimStart(), s.trimEnd(), s.toLowerCase(),
         s.toUpperCase(), s.includes('World'), s.includes('x'), s.startsWith('  He'), s.endsWith('  '),
         s.indexOf('o'), s.indexOf('zz'), s.length];",
        json!(["Hello World", "Hello World  ", "  Hello World", "  hello world  ", "  HELLO WORLD  ",
               true, false, true, true, 6, -1, 15]),
    )
    .await;
    returns(
        "const s = 'a,b,,c'; return [s.split(','), s.split(''), s.split(), s.split(',', 2), 'héllo'.split(''),
         ''.split(','), ''.split(''), 'abc'.split('b'), 'a,b,c'.split(',', 0), 'abc'.split('', 2),
         'abc'.split(undefined, 0), 'a,b'.split(',', -1), 'a,b'.split(',', 1.9), 'a,b'.split(',', NaN),
         ''.split(), 'anullb'.split(null)];",
        json!([["a", "b", "", "c"], ["a", ",", "b", ",", ",", "c"], ["a,b,,c"], ["a", "b"],
               ["h", "é", "l", "l", "o"], [""], [], ["a", "c"], [], ["a", "b"], [], ["a", "b"], ["a"],
               [], [""], ["a", "b"]]),
    )
    .await;
    returns(
        "return ['aXbXc'.replace('X', '-'), 'aXbXc'.replaceAll('X', '-'), 'ab'.replaceAll('', '-'),
         'ab'.replace('', '-'), 'abc'.replace('z', '-'), 'aaa'.replaceAll('aa', 'b'), 'abc'.replace('b'),
         'abc'.replaceAll('b'), 'a undefined'.replace(), 'abc'.concat('d', 1, null)];",
        json!(["a-bXc", "a-b-c", "-a-b-", "-ab", "abc", "ba", "aundefinedc", "aundefinedc",
               "a undefined", "abcd1null"]),
    )
    .await;
    returns(
        "return ['ab'.repeat(3), 'ab'.repeat(0), 'ab'.repeat(2.7), 'ab'.repeat(NaN), 'ab'.repeat('x'),
         'ab'.repeat(-0.5), 'ab'.repeat('2'), 'ab'.repeat(), 'ab'.repeat(null)];",
        json!(["ababab", "", "abab", "", "", "", "abab", "", ""]),
    )
    .await;
    returns(
        "return ['abcdef'.slice(1, 3), 'abcdef'.slice(-2), 'abcdef'.slice(2), 'abcdef'.slice(4, 1),
         'abcdef'.substring(1, 3), 'abcdef'.substring(-2), 'abcdef'.substring(4, 1), 'abcdef'.slice(-3, -1),
         'abcdef'.slice(), 'abcdef'.substring(NaN, 2), 'abcdef'.slice(1, undefined),
         'abcdef'.substring(1, undefined), 'abcdef'.substring(5, -3), 'abcdef'.slice(2, NaN),
         'abcdef'.slice(-Infinity, Infinity), 'abcdef'.substring(Infinity, -Infinity),
         'abcdef'.slice(1.7, 3.2), 'héllo'.slice(1, 2)];",
        json!(["bc", "ef", "cdef", "", "bc", "abcdef", "bcd", "de", "abcdef", "ab", "bcdef", "bcdef",
               "abcde", "", "abcdef", "abcdef", "bc", "é"]),
    )
    .await;
    returns(
        "return ['abcabc'.indexOf('c', 3), 'abc'.indexOf('c', -5), 'abc'.indexOf('', 10), 'abc'.indexOf(''),
         'abc'.includes('a', 1), 'abc'.includes('a', -1), 'abc'.startsWith('b', 1), 'abc'.startsWith('a', NaN),
         'abc'.endsWith('b', 2), 'abc'.endsWith('c', 99), 'abc'.endsWith('a', -1), 'abc'.endsWith('', -1),
         'abc'.includes(), 'undefined'.includes(), 'abc'.indexOf('b', undefined),
         'abc'.startsWith('a', undefined), 'abc'.endsWith('c', undefined), 'abc'.indexOf('c', Infinity),
         'héllo'.indexOf('l'), 'héllo'.indexOf('l', 3)];",
        json!([5, 2, 3, 0, false, true, true, true, true, true, false, true, false, true, 1, true, true,
               -1, 2, 3]),
    )
    .await;
    for count in ["-1.5", "-3", "-Infinity", "Infinity", "-1"] {
        returns(
            &format!("try {{ 'ab'.repeat({count}); }} catch (e) {{ return [e.name, e.message]; }}"),
            json!(["RangeError", format!("Invalid count value: {count}")]),
        )
        .await;
    }
}
