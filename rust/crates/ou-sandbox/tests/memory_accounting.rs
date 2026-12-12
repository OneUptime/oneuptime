//! The memory limit counts what a script holds: every copy of a value that is
//! alive, and nothing that has been dropped.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 30_000,
                ..SandboxOptions::default()
            },
        )
        .await
}

fn ran_out_of_memory(result: &SandboxResult) -> bool {
    result
        .script_error
        .as_deref()
        .is_some_and(|error| error.starts_with("Script memory limit exceeded ("))
}

#[tokio::test]
async fn copies_of_a_value_count_towards_the_limit() {
    // Reading `s` copies it, so the array holds twenty strings of 4 MiB:
    // 80 MiB, past the 64 MiB limit. Only the 24 bytes of each slot used to
    // be counted, so a short script could hold any number of copies.
    let copies = run(&format!(
        "const s = 'x'.repeat(4 * 1024 * 1024); const copies = [{}]; return copies.length;",
        vec!["s"; 20].join(", ")
    ))
    .await;
    assert!(ran_out_of_memory(&copies), "{:?}", copies.script_error);
    assert_eq!(copies.return_value, json!(null));

    // A closure keeps the scope it was made in, and every copy bound there.
    let closures = run("const s = 'x'.repeat(4 * 1024 * 1024); const keep = [];
         for (let i = 0; i < 20; i++) { const copy = s; keep.push(() => copy.length); }
         return keep.length;")
    .await;
    assert!(ran_out_of_memory(&closures), "{:?}", closures.script_error);

    // Iterating a string makes a string of each character.
    let characters = run(
        "const s = 'x'.repeat(4 * 1024 * 1024); let n = 0; for (const c of s) { n++; } return n;",
    )
    .await;
    assert!(
        ran_out_of_memory(&characters),
        "{:?}",
        characters.script_error
    );
}

#[tokio::test]
async fn memory_a_script_lets_go_of_is_free_again() {
    // Each `+=` drops the shorter string it replaces. Counting every string
    // ever made, the limit used to be reached at about 11,500 characters.
    let built =
        run("let s = ''; for (let i = 0; i < 20000; i++) { s += 'x'; } return s.length;").await;
    assert_eq!(built.script_error, None);
    assert_eq!(built.return_value, json!(20000));

    // Fifty calls each copy 8 MiB into the callee's scope, one at a time.
    let calls = run(
        "const big = 'x'.repeat(8 * 1024 * 1024); function size(v) { return v.length; }
         let total = 0; for (let i = 0; i < 50; i++) { total += size(big); } return total;",
    )
    .await;
    assert_eq!(calls.script_error, None);
    assert_eq!(calls.return_value, json!(50 * 8 * 1024 * 1024));

    // A value that is no longer bound anywhere no longer counts.
    let replaced = run(
        "let big = ''; for (let i = 0; i < 40; i++) { big = 'x'.repeat(4 * 1024 * 1024) + i; }
         return big.length;",
    )
    .await;
    assert_eq!(replaced.script_error, None);
    assert_eq!(replaced.return_value, json!(4 * 1024 * 1024 + 2));
}
