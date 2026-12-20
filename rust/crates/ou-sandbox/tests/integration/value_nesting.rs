//! A variable cannot hold a value nested deeper than `MAX_VALUE_DEPTH`: every
//! walk over values (copying, printing, dropping) recurses on the native stack.

use ou_sandbox::js::value::MAX_VALUE_DEPTH;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run_unbounded(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                script_timeout_ms: 600_000,
                fuel_limit: u64::MAX,
                memory_limit_bytes: usize::MAX,
                ..SandboxOptions::default()
            },
        )
        .await
}

#[tokio::test]
async fn nesting_values_without_end_fails_the_script_instead_of_the_process() {
    // Each `a = [a]` nests one level deeper. Given the time, this used to
    // overflow the interpreter's stack, aborting the whole process.
    let result = run_unbounded(
        "let a = []; for (let i = 0; i < 1000000; i++) { a = [a]; } return 'unreachable';",
    )
    .await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Value nesting exceeds the maximum depth (1000)")
    );
    assert_eq!(MAX_VALUE_DEPTH, 1_000);
}

#[tokio::test]
async fn values_nested_up_to_the_limit_work_and_the_error_can_be_caught() {
    let result = run_unbounded(
        "let a = 0; for (let i = 0; i < 1000; i++) { a = [a]; }
         let depth = 0; let probe = a; while (Array.isArray(probe)) { probe = probe[0]; depth++; }
         let caught = '';
         try { const deeper = [a]; } catch (e) { caught = e.message; }
         let o = {}; let objects = 0;
         try { for (let i = 0; i < 2000; i++) { o = { o }; objects++; } } catch (e) { caught += ' / ' + objects; }
         return [depth, caught];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!([1000, "Value nesting exceeds the maximum depth (1000) / 999"])
    );
}

#[tokio::test]
async fn a_value_made_in_one_go_is_walked_to_see_how_deep_it_nests() {
    // JSON.parse makes a value nested 1,000 deep at once. One level down, in
    // a property, it is past the limit, as an `a = [a]` loop's value would
    // be. V8 keeps it ("kept").
    let result = run_unbounded(
        "const text = '['.repeat(1000) + ']'.repeat(1000); const o = {};
         try { o.deep = JSON.parse(text); } catch (e) { return e.message; } return 'kept';",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!("Value nesting exceeds the maximum depth (1000)")
    );
}
