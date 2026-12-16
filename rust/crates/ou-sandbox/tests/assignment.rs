//! Assignments, updates and array methods reaching into variables, against
//! Node running the same code as `VMRunner` does. Values are copied when
//! read, so a change has to land in the variable itself to be kept.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::{json, Value};

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn changes_land_in_the_property_or_element_they_name() {
    let cases: [(&str, Value); 9] = [
        (
            "const o = {inner: {list: []}}; o.inner.x = 1; o.inner.list.push(2); o['inner']['y'] = 3; return o;",
            json!({"inner": {"list": [2], "x": 1, "y": 3}}),
        ),
        (
            "const o = {n: 1}; o.n++; ++o.n; const a = [1, [5]]; a[0]++; a[1][0]--;
             const r = [o.n++, ++o.n, o.n--]; return [o, a, r];",
            json!([{"n": 4}, [2, [4]], [3, 5, 5]]),
        ),
        (
            "const list = [1]; const add = () => { list.push(2); return 3; }; list.push(add()); return list;",
            json!([1, 2, 3]),
        ),
        (
            "const m = {rows: [[1]]}; m.rows[0].push(2); m.rows.push([3]); m.rows[2] = 'z'; m.rows[4] = 'w'; return m;",
            json!({"rows": [[1, 2], [3], "z", null, "w"]}),
        ),
        // The index is evaluated once.
        (
            "const a = [[0], [0]]; let i = 0; a[i++].push(9); return [a, i];",
            json!([[[0, 9], [0]], 1]),
        ),
        (
            "const o = {n: 1}; const f = () => { o.m = 5; return 2; }; o.n += f();
             o.s = 'a'; o.s += 'b'; o.q ??= 7; o.q ||= 8; return o;",
            json!({"n": 3, "m": 5, "s": "ab", "q": 7}),
        ),
        ("const o = {}; return [o.list?.push(1), o];", json!([null, {}])),
        (
            "const s = 'str'; s.x = 1; const n = 5; n.y = 2; return [s.x, n.y, s];",
            json!([null, null, "str"]),
        ),
        (
            "return new Date(0).getTime() + new Date(5).getTime();",
            json!(5),
        ),
    ];
    for (code, expected) in cases {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
    }
}

#[tokio::test]
async fn assigning_where_nothing_can_be_kept_fails_as_in_node() {
    for (code, message) in [
        (
            "let u; u.x = 1;",
            "Cannot set properties of undefined (setting 'x')",
        ),
        (
            "const o = {}; o.a.b = 1;",
            "Cannot set properties of undefined (setting 'b')",
        ),
        (
            "const o = {a: null}; o.a.b = 1;",
            "Cannot set properties of null (setting 'b')",
        ),
        (
            "const a = []; a[0].x = 1;",
            "Cannot set properties of undefined (setting 'x')",
        ),
        (
            "const o = {}; o.a.b += 1;",
            "Cannot read properties of undefined (reading 'b')",
        ),
        (
            "const o = {}; o.a.b.c = 1;",
            "Cannot read properties of undefined (reading 'b')",
        ),
        ("undeclared.x = 1;", "undeclared is not defined"),
        ("undeclared += 1;", "undeclared is not defined"),
        ("nope++;", "nope is not defined"),
        // These do not compile.
        (
            "let a = 1; (a + 1) = 2;",
            "Invalid left-hand side in assignment",
        ),
        (
            "console.log('ran'); 1++;",
            "Invalid left-hand side expression in postfix operation",
        ),
        (
            "++1;",
            "Invalid left-hand side expression in prefix operation",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
        assert!(result.log_messages.is_empty(), "{code}");
    }
}

#[tokio::test]
async fn an_optional_call_of_a_missing_method_is_undefined() {
    let result = run(
        "const o = {f: () => 1, n: null}; let u; const d = new Date(5);
         return [o.f?.(), o.g?.(), o.n?.(), u?.(), u?.f(), o?.f(), d.getTime?.()];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([1, null, null, null, null, 1, 5])
    );
    let result = run("const o = {x: 1}; return o.x?.();").await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("o.x is not a function")
    );
}

/// Array indices stop at 2^32 - 2: a larger integer key names an ordinary
/// property, kept on the array without altering `length` or JSON array
/// elements (matching Node / V8). A key at the very top of the machine's
/// integers used to stop the interpreter's thread.
#[tokio::test]
async fn an_integer_key_past_the_array_indices_names_a_property() {
    for (code, expected) in [
        (
            "const a = []; a['18446744073709551615'] = 1; return [a.length, a];",
            json!([0, []]),
        ),
        (
            "const a = [1]; a['18446744073709551614'] = 2; return [a.length, a];",
            json!([1, [1]]),
        ),
        (
            "const a = []; a['4294967295'] = 1; return [a.length, a, a['4294967295']];",
            json!([0, [], 1]),
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
    }

    // The last index is an index. Arrays here are dense, so it asks for an
    // array 2^32 - 1 long and the script is refused before anything is
    // allocated, where Node's sparse array answers 4294967295.
    let result = run("const a = []; a['4294967294'] = 1; return a.length;").await;
    assert!(
        result
            .script_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Script memory limit exceeded")),
        "{:?}",
        result.script_error
    );
}
