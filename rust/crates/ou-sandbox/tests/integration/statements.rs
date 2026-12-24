//! Statements, against Node running the same code as `VMRunner` does.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

#[tokio::test]
async fn each_for_loop_iteration_has_bindings_of_its_own() {
    let result = run("const fns = [];
         for (let i = 0; i < 3; i++) { fns.push(() => i); }
         const skipped = [];
         for (let i = 0; i < 3; i++) { skipped.push(() => i); i++; }
         const continued = [];
         for (let i = 0; i < 3; i++) { if (i === 1) { continue; } continued.push(() => i); }
         let shared = 0; const outer = [];
         for (shared = 0; shared < 2; shared++) { outer.push(() => shared); }
         return [fns.map(f => f()), skipped.map(f => f()), continued.map(f => f()), outer.map(f => f())];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([[0, 1, 2], [1, 3], [0, 2], [2, 2]])
    );
}

#[tokio::test]
async fn for_in_and_for_of_go_over_what_javascript_goes_over() {
    let result = run("const r = [];
         for (const i in [5, 6]) r.push(i);
         for (const i in 'xy') r.push(i);
         for (const k in null) r.push(k);
         for (const k in 5) r.push(k);
         for (const k in {only: 1}) r.push(k);
         return r;")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(["0", "1", "0", "1", "only"]));

    for (code, message) in [
        (
            "const o = {a: 1}; for (const v of o) {}",
            "o is not iterable",
        ),
        (
            "const o = {a: {}}; for (const v of o.a) {}",
            "o.a is not iterable",
        ),
        ("for (const v of 5) {}", "5 is not iterable"),
        ("for (const v of null) {}", "null is not iterable"),
        ("for (const v of true) {}", "true is not iterable"),
        ("let u; for (const v of u) {}", "u is not iterable"),
        (
            "const o = {}; const k = 'z'; for (const v of o[k]) {}",
            "o[k] is not iterable",
        ),
        (
            "const fn = () => 1; for (const v of fn()) {}",
            "fn is not a function or its return value is not iterable",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
    }
}

#[tokio::test]
async fn break_and_continue_outside_loops_do_not_compile() {
    for (code, message) in [
        ("break;", "Illegal break statement (line 1, column 1)"),
        (
            "continue;",
            "Illegal continue statement: no surrounding iteration statement (line 1, column 1)",
        ),
        // Refused before anything runs.
        (
            "console.log('ran'); break;",
            "Illegal break statement (line 1, column 21)",
        ),
        (
            "for (const x of [1]) { const f = () => { break; }; }",
            "Illegal break statement (line 1, column 42)",
        ),
        (
            "while (true) { function f() { continue; } }",
            "Illegal continue statement: no surrounding iteration statement (line 1, column 31)",
        ),
        (
            "switch (1) { case 1: continue; }",
            "Illegal continue statement: no surrounding iteration statement (line 1, column 22)",
        ),
    ] {
        let result = run(code).await;
        assert_eq!(result.script_error.as_deref(), Some(message), "{code}");
        assert!(result.log_messages.is_empty(), "{code}");
    }

    let legal = run("let n = 0;
         while (n < 3) { switch (n) { case 1: n += 10; continue; default: n++; } }
         switch (1) { case 1: break; }
         for (;;) { const f = function () { for (;;) { break; } return 1; }; n += f(); break; }
         return n;")
    .await;
    assert_eq!(legal.script_error, None);
    assert_eq!(legal.return_value, json!(12));
}

#[tokio::test]
async fn recursion_goes_hundreds_of_calls_deep_and_its_limit_can_be_caught() {
    // Node allows some 10,000 calls; the sandbox some 800 of these.
    let result = run("const depth = (n) => n === 0 ? 0 : 1 + depth(n - 1);
         const tree = (n) => n === 0 ? [] : [tree(n - 1)];
         let reached = 0;
         const forever = (n) => { reached = n; return forever(n + 1); };
         let error = null;
         try { forever(0); } catch (e) { error = [e.name, e.message]; }
         return [depth(500), JSON.stringify(tree(3)), reached > 500, error];")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([
            500,
            "[[[[]]]]",
            true,
            ["RangeError", "Maximum call stack size exceeded"]
        ])
    );

    let result = run("function f(n) { return [f(n + 1)]; } return f(0);").await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Maximum call stack size exceeded")
    );
}
