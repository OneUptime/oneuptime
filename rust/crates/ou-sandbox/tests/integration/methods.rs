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
         'abcdef'.slice(1.7, 3.2), 'héllo'.slice(1, 2), 'héllo wörld'.slice(-4),
         'héllo wörld'.substring(1, 3), 'añb€c'.slice(1, -1), 'añb€c'.substring(4, 1), 'ü'.slice(1),
         '€€€'.slice(1, 2)];",
        json!(["bc", "ef", "cdef", "", "bc", "abcdef", "bcd", "de", "abcdef", "ab", "bcdef", "bcdef",
               "abcde", "", "abcdef", "abcdef", "bc", "é", "örld", "él", "ñb€", "ñb€", "", "€"]),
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

#[tokio::test]
async fn array_methods_work_as_javascripts() {
    returns(
        "const a = [1, 2, 3]; const p = a.pop(); const e = []; const q = e.pop();
         return [p, a, q, e, a.join('-'), [1, null, undefined, 2].join(), [].join(), [[1, 2], [3]].join(';'),
         a.includes(2), a.includes('2'), a.indexOf(2), a.indexOf(9), [NaN].includes(NaN), [NaN].indexOf(NaN),
         [0].includes(-0)];",
        json!([3, [1, 2], null, [], "1-2", "1,,,2", "", "1,2;3", true, false, 1, -1, true, -1, true]),
    )
    .await;
    returns(
        "const a = [1, 2, 3, 4, 5]; return [a.slice(1, 3), a.slice(-2), a.slice(), a.slice(3, 1),
         a.slice(-10, 2), a.slice(2, -1), [1, 2, 3].slice(1, undefined), [1, 2, 3].slice(1.5),
         [1, 2, 3].slice(NaN, 2), [1, 2, 3].slice(-Infinity), a.concat([6, 7], 8, [[9]]), [3, 1, 2].reverse()];",
        json!([[2, 3], [4, 5], [1, 2, 3, 4, 5], [], [1, 2], [3, 4], [2, 3], [2, 3], [1, 2], [1, 2, 3],
               [1, 2, 3, 4, 5, 6, 7, 8, [9]], [2, 1, 3]]),
    )
    .await;
    returns(
        "return [[1, [2, [3, [4]]]].flat(), [1, [2, [3, [4]]]].flat(2), [1, [2, [3, [4]]]].flat(Infinity),
         [[]].flat(), [1, [2, [3]]].flat(0), [1, [2, [3]]].flat(-1), [1, [2, [3]]].flat('x'),
         [1, [2]].flat(undefined), [[1], [[2]]].flat(1.9)];",
        json!([[1, 2, [3, [4]]], [1, 2, 3, [4]], [1, 2, 3, 4], [], [1, [2, [3]]], [1, [2, [3]]],
               [1, [2, [3]]], [1, 2], [1, [2]]]),
    )
    .await;
    returns(
        "const a = [1, 2, 3]; const r = []; [1, 2].forEach((x, i) => r.push([x, i]));
         return [a.map((x, i) => x * i), a.filter((x) => x % 2), a.reduce((s, x) => s + x),
         a.reduce((s, x) => s + x, 10), a.find((x) => x > 1), a.find((x) => x > 5), a.some((x) => x > 2),
         a.some((x) => x > 5), a.every((x) => x > 0), a.every((x) => x > 1), [].every((x) => false),
         [].some((x) => true), r, [1, 2].reduce((s, x) => s + x, ''), [5].reduce((s, x) => s + x),
         [1, 2, 3].reduce((s, x, i) => s + i, 0)];",
        json!([[0, 2, 6], [1, 3], 6, 16, 2, null, true, false, true, false, true, false,
               [[1, 0], [2, 1]], "12", 5, 3]),
    )
    .await;
}

#[tokio::test]
async fn array_methods_call_back_any_function_and_refuse_the_rest() {
    returns(
        "return [['1', '2', '3'].map(Number), [0, 1, '', 'a', null].filter(Boolean),
         ['1', '2', '3'].map(parseInt), ['a b'].map(encodeURIComponent), [1, 2].some(isNaN),
         [1, 2].every(isFinite), ['x'].find(isNaN)];",
        json!([
            [1, 2, 3],
            [1, "a"],
            [1, null, null],
            ["a%20b"],
            false,
            true,
            "x"
        ]),
    )
    .await;
    for (call, message) in [
        ("[1].map(5)", "number 5 is not a function"),
        ("[1].filter()", "undefined is not a function"),
        ("[1].reduce('x')", "string \"x\" is not a function"),
        ("[1].find(null)", "object null is not a function"),
        ("[1].some(1.5)", "number 1.5 is not a function"),
        ("[1].every({})", "object is not a function"),
        ("[1].map(true)", "boolean true is not a function"),
        ("[1].map([])", "object is not a function"),
        ("[].forEach(3)", "number 3 is not a function"),
        ("[1].map(JSON)", "object is not a function"),
        ("[1].map(JSON.foo)", "undefined is not a function"),
        (
            "[].reduce((a, b) => a)",
            "Reduce of empty array with no initial value",
        ),
    ] {
        returns(
            &format!("try {{ {call}; }} catch (e) {{ return [e.name, e.message]; }}"),
            json!(["TypeError", message]),
        )
        .await;
    }
}

/// A list that a function changes while a method goes through it.
#[tokio::test]
async fn a_list_is_read_as_it_is_when_an_items_turn_comes() {
    returns(
        "const seen = [];
        const read = (name, change, ...start) => {
            const list = [1, 2, 3, 4], items = [];
            const answer = list[name]((...given) => {
                const [item, place] = given.slice(-3);
                items.push(place + ':' + item);
                change(list);
                return name === 'filter' || name === 'every';
            }, ...start);
            seen.push([name, ...items, '=', JSON.stringify(answer)].join(' '));
        };
        for (const name of ['forEach', 'map', 'filter', 'flatMap', 'some', 'every', 'find', 'findLast']) {
            read(name, (list) => { list[2] = 'new'; });
            read(name, (list) => { list.pop(); });
            read(name, (list) => { list.push(5); });
        }
        for (const name of ['reduce', 'reduceRight']) {
            read(name, (list) => { list[2] = 'new'; }, 0);
            read(name, (list) => { list.pop(); });
        }
        return seen;",
        json!([
            "forEach 0:1 1:2 2:new 3:4 = ",
            "forEach 0:1 1:2 = ",
            "forEach 0:1 1:2 2:3 3:4 = ",
            "map 0:1 1:2 2:new 3:4 = [false,false,false,false]",
            "map 0:1 1:2 = [false,false,null,null]",
            "map 0:1 1:2 2:3 3:4 = [false,false,false,false]",
            r#"filter 0:1 1:2 2:new 3:4 = [1,2,"new",4]"#,
            "filter 0:1 1:2 = [1,2]",
            "filter 0:1 1:2 2:3 3:4 = [1,2,3,4]",
            "flatMap 0:1 1:2 2:new 3:4 = [false,false,false,false]",
            "flatMap 0:1 1:2 = [false,false]",
            "flatMap 0:1 1:2 2:3 3:4 = [false,false,false,false]",
            "some 0:1 1:2 2:new 3:4 = false",
            "some 0:1 1:2 = false",
            "some 0:1 1:2 2:3 3:4 = false",
            "every 0:1 1:2 2:new 3:4 = true",
            "every 0:1 1:2 = true",
            "every 0:1 1:2 2:3 3:4 = true",
            "find 0:1 1:2 2:new 3:4 = ",
            "find 0:1 1:2 2:undefined 3:undefined = ",
            "find 0:1 1:2 2:3 3:4 = ",
            "findLast 3:4 2:new 1:2 0:1 = ",
            "findLast 3:4 2:3 1:2 0:1 = ",
            "findLast 3:4 2:3 1:2 0:1 = ",
            "reduce 0:1 1:2 2:new 3:4 = false",
            "reduce 1:2 2:3 = false",
            "reduceRight 3:4 2:new 1:2 0:1 = false",
            "reduceRight 2:3 1:2 0:1 = false",
        ]),
    )
    .await;
}
