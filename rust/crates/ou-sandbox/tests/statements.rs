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
