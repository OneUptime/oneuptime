//! The memory limit counts what a script holds: every value that is alive,
//! what copies of a value share counted once, and nothing that has been
//! dropped.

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

const FOUR_MIB: usize = 4 * 1024 * 1024;

#[tokio::test]
async fn copies_of_a_value_share_what_it_holds() {
    // V8 holds a string once, however many variables and slots refer to it,
    // and so does the interpreter: twenty copies of 4 MiB are 4 MiB, where
    // each copy used to be a string of its own, 80 MiB past the 64 MiB limit
    // (#14098).
    let copies = run(&format!(
        "const s = 'x'.repeat(4 * 1024 * 1024); const copies = [{}]; return copies.length;",
        vec!["s"; 20].join(", ")
    ))
    .await;
    assert_eq!(copies.script_error, None);
    assert_eq!(copies.return_value, json!(20));
    assert!(
        copies.peak_memory_bytes < 2 * FOUR_MIB,
        "{}",
        copies.peak_memory_bytes
    );

    // A closure keeps the scope it was made in, and the copy bound there.
    let closures = run("const s = 'x'.repeat(4 * 1024 * 1024); const keep = [];
         for (let i = 0; i < 20; i++) { const copy = s; keep.push(() => copy.length); }
         return keep.length;")
    .await;
    assert_eq!(closures.script_error, None);
    assert_eq!(closures.return_value, json!(20));
    assert!(
        closures.peak_memory_bytes < 2 * FOUR_MIB,
        "{}",
        closures.peak_memory_bytes
    );
}

#[tokio::test]
async fn each_character_iterated_is_a_string_of_its_own() {
    // Iterating a string makes a string of each character, each in a slot
    // and a holder of its own: 4 Mi of them are past the limit. V8, which
    // keeps one string for each such character, takes this loop.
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
