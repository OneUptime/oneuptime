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
         for (const b of Buffer.from('ab')) r.push(b);
         return r;")
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!(["0", "1", "0", "1", "only", 97, 98])
    );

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
