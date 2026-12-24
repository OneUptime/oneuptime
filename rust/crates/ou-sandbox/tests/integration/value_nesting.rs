//! Values nest as deep as a script's memory holds them. What goes through all their levels at
//! once may go too deep: then the script fails, and never the server.

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

const TOO_DEEP: &str = "Maximum call stack size exceeded";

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
async fn values_nest_as_deep_as_the_memory_holds() {
    let result = run_unbounded(
        "let a = []; for (let i = 0; i < 100000; i++) a = [a];
         let depth = 0; for (let b = a; b.length; b = b[0]) depth++;
         const made = { deep: JSON.parse('['.repeat(5000) + ']'.repeat(5000)) };
         return [depth, JSON.stringify(made).length];",
    )
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!([100_000, 10_009]));
}

/// A script can catch what goes too deep in its own functions and in most built-in ones.
#[tokio::test]
async fn going_too_deep_can_be_caught() {
    for walk in [
        "JSON.stringify(a)",
        "String(a)",
        "(function down() { return down() + 1; })()",
    ] {
        let result = run_unbounded(&format!(
            "let a = []; for (let i = 0; i < 100000; i++) a = [a];
             try {{ {walk}; }} catch (error) {{ return [error.name, error.message]; }}"
        ))
        .await;
        assert_eq!(result.script_error, None, "{walk}");
        assert_eq!(
            result.return_value,
            json!(["RangeError", TOO_DEEP]),
            "{walk}"
        );
    }
}

#[tokio::test]
async fn whatever_goes_too_deep_ends_the_script_and_not_the_process() {
    for code in [
        "const a = []; a.push(a); return a.flat(Infinity);",
        "return JSON.parse('['.repeat(3000000) + ']'.repeat(3000000)).length;",
        "return new Function('return ' + '('.repeat(500000) + '1' + ')'.repeat(500000))();",
        "const down = () => down() + 1; return down();",
    ] {
        let result = run_unbounded(code).await;
        assert_eq!(result.script_error.as_deref(), Some(TOO_DEEP), "{code}");
        assert!(!result.has_engine_stopped, "{code}");
    }
}
