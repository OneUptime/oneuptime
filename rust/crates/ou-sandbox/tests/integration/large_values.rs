//! A script's large values cost what V8's cost (#14098): reading one shares
//! it, however large it is, and changing one changes it where it is, without
//! a second copy. Every value returned here is what Node's VMRunner returned.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 20_000,
                ..SandboxOptions::default()
            },
        )
        .await
}

/// The most a script held, besides what the engine takes for itself.
async fn most_held(result: &SandboxResult) -> usize {
    let empty = run("return 1;").await;
    result
        .peak_memory_bytes
        .saturating_sub(empty.peak_memory_bytes)
}

#[tokio::test]
async fn an_array_pushed_onto_grows_where_it_is() {
    // 50,000 slots of 16 bytes are 0.8 MB.
    for code in [
        "const a = []; for (let i = 0; i < 50000; i++) { a.push(i); } return a.length;",
        "const o = { list: [] }; for (let i = 0; i < 50000; i++) { o.list.push(i); }
         return o.list.length;",
    ] {
        let pushed = run(code).await;
        assert_eq!(pushed.script_error, None, "{code}");
        assert_eq!(pushed.return_value, json!(50000), "{code}");
        let held = most_held(&pushed).await;
        assert!(held < 2 * 1024 * 1024, "{code}: {held}");
    }
}

#[tokio::test]
async fn a_string_added_to_grows_where_it_is() {
    // A million characters: `s + x` was a new string, made while the old one
    // was still held, twice the memory.
    for code in [
        "let s = ''; for (let i = 0; i < 1000; i++) { s += 'x'.repeat(1000); } return s.length;",
        "const o = { log: '' }; for (let i = 0; i < 1000; i++) { o.log += 'x'.repeat(1000); }
         return o.log.length;",
    ] {
        let added = run(code).await;
        assert_eq!(added.script_error, None, "{code}");
        assert_eq!(added.return_value, json!(1_000_000), "{code}");
        let held = most_held(&added).await;
        assert!(held < 1_500_000, "{code}: {held}");
    }
}

#[tokio::test]
async fn a_change_made_in_place_is_the_one_javascript_makes() {
    let cases = [
        // A copy taken before keeps what it had.
        (
            "let s = 'ab'; s += s; const t = s; s += '!'; return [s, t];",
            json!(["abab!", "abab"]),
        ),
        (
            "const a = [1]; const n = a.push(2, 3); const p = a.pop(); const r = a.reverse();
             return [n, p, r, a];",
            json!([3, 3, [2, 1], [2, 1]]),
        ),
        (
            "return [[1, 2].push(3), [3, 1, 2].reverse(), [4, 5].pop()];",
            json!([3, [2, 1, 3], 5]),
        ),
        (
            "let n = 1; n += 2; let s = 'a'; s += 1; const o = { t: 'x' }; o.t += o.t;
             return [n, s, o.t];",
            json!([3, "a1", "xx"]),
        ),
        (
            "const rows = [[1], [2]]; const n = rows[1].push(3); const logs = ['a'];
             logs[0] += 'b'; return [n, rows, logs];",
            json!([2, [[1], [2, 3]], ["ab"]]),
        ),
        ("return { a: [1], a: 2 };", json!({ "a": 2 })),
        // What is added or pushed may put another value where the string or
        // array was: the one read is changed, as V8 changes it.
        (
            "let s = 'ab'; s += (() => { s = 'z'; return 'y'; })(); return s;",
            json!("aby"),
        ),
        (
            "let a = [1]; const n = a?.push((() => { a = 'x'; return 2; })()); return [n, a];",
            json!([2, "x"]),
        ),
        (
            "const o = { list: [1] };
             const n = o.list?.push((() => { o.list = []; return 2; })()); return [n, o.list];",
            json!([2, []]),
        ),
        (
            "let a = [1, 2]; const r = a?.reverse((() => { a = []; return 0; })()); return [r, a];",
            json!([[2, 1], []]),
        ),
        (
            "let o = { list: [1] }; const n = o.list?.push((() => { o = 5; return 2; })());
             return [n, o];",
            json!([2, 5]),
        ),
    ];
    for (code, expected) in cases {
        let result = run(code).await;
        assert_eq!(result.script_error, None, "{code}");
        assert_eq!(result.return_value, expected, "{code}");
    }
}

#[tokio::test]
async fn a_property_written_does_not_count_the_object_again() {
    // Each write used to count every property the object had: 50,000 took
    // past twenty seconds.
    let written = run(
        "const o = {}; for (let i = 0; i < 50000; i++) { o['k' + i] = i; }
         return Object.keys(o).length;",
    )
    .await;
    assert_eq!(written.script_error, None);
    assert_eq!(written.return_value, json!(50000));
}

#[tokio::test]
async fn a_value_bound_again_is_not_walked_again() {
    // Each binding used to walk the 20,000 arrays `big` holds, to see how
    // deep they nest: past twenty seconds.
    let bound = run(
        "const big = []; for (let i = 0; i < 20000; i++) { big.push([i]); }
         let n = 0; for (let i = 0; i < 20000; i++) { const b = big; n += b.length; }
         return n;",
    )
    .await;
    assert_eq!(bound.script_error, None);
    assert_eq!(bound.return_value, json!(400_000_000));
}

#[tokio::test]
async fn a_function_changes_an_argument_it_was_given_where_it_is() {
    // `reduce` hands its object to the callback, which adds to it. The
    // callback's copy used to be one of two: the object was copied at each
    // call, quadratic time and twice the memory.
    let reduced = run(
        "const ids = []; for (let i = 0; i < 3000; i++) { ids.push(i); }
         const o = ids.reduce((acc, i) => { acc['k' + i] = i; return acc; }, {});
         return o.k2999;",
    )
    .await;
    assert_eq!(reduced.script_error, None);
    assert_eq!(reduced.return_value, json!(2999));
    let held = most_held(&reduced).await;
    assert!(held < 450_000, "{held}");
}

/// One call takes about as many values as in the sandbox of Node.js.
#[tokio::test]
async fn a_long_list_is_spread_into_a_call() {
    let result = run(
        "const values = Array.from({ length: 300_000 }, (_, n) => n);
         const all = [];
         all.push(...values);
         let error;
         try { Math.max(...Array(1_100_000)); } catch (e) { error = e.name + ': ' + e.message; }
         return [Math.max(...values), Math.min.apply(null, values), all.length,
             ((...given) => given.length)(...values), error];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            299_999,
            0,
            300_000,
            300_000,
            "RangeError: Maximum call stack size exceeded"
        ])
    );
}
