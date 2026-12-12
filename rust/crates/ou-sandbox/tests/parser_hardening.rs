//! A script cannot make the parser recurse without bound: however it nests,
//! it gets a syntax error naming the depth limit, never a native stack
//! overflow (which aborts the whole host process, every other run with it).

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;
use std::error::Error;
use std::sync::mpsc;
use std::time::Duration;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

fn is_depth_error(result: &SandboxResult) -> bool {
    result
        .script_error
        .as_deref()
        .is_some_and(|e| e == "Expression nesting exceeds maximum depth (256)")
}

const DEEP: usize = 20_000;

#[tokio::test]
async fn every_recursive_construct_stops_at_the_depth_limit() {
    let shapes: Vec<(&str, String)> = vec![
        ("prefix operators", format!("return {}1;", "!".repeat(DEEP))),
        (
            "typeof chain",
            format!("return {}1;", "typeof ".repeat(DEEP)),
        ),
        ("await chain", format!("return {}1;", "await ".repeat(DEEP))),
        (
            "exponent chain",
            format!("return 1{};", " ** 1".repeat(DEEP)),
        ),
        (
            "assignment chain",
            format!("let a; {}1;", "a = ".repeat(DEEP)),
        ),
        (
            "ternary chain",
            format!("return {}0;", "1 ? 1 : ".repeat(DEEP)),
        ),
        (
            "nested arrays",
            format!("return {}1{};", "[".repeat(DEEP), "]".repeat(DEEP)),
        ),
        (
            "nested objects",
            format!("return {}1{};", "{a:".repeat(DEEP), "}".repeat(DEEP)),
        ),
        (
            "nested calls",
            format!("return {}1{};", "String(".repeat(DEEP), ")".repeat(DEEP)),
        ),
        ("arrow chain", format!("return {}1;", "x => ".repeat(DEEP))),
        (
            "nested parentheses",
            format!("return {}1{};", "(".repeat(DEEP), ")".repeat(DEEP)),
        ),
        (
            "nested template literals",
            format!("return {}1{};", "`${".repeat(DEEP), "}`".repeat(DEEP)),
        ),
        (
            "nested blocks",
            format!("{}return 1;{}", "{".repeat(DEEP), "}".repeat(DEEP)),
        ),
        (
            "nested ifs",
            format!("{}return 1;", "if (true) ".repeat(DEEP)),
        ),
    ];
    for (shape, code) in shapes {
        let result = run(&code).await;
        assert!(
            is_depth_error(&result),
            "{shape}: {:?}",
            result.script_error
        );
        assert_eq!(result.return_value, json!(null), "{shape}");
    }
}

#[tokio::test]
async fn ordinary_nesting_still_parses_and_runs() {
    let parens = format!("return {}7{};", "(".repeat(60), ")".repeat(60));
    assert_eq!(run(&parens).await.return_value, json!(7));

    let arrays = format!("return {}7{};", "[".repeat(30), "]".repeat(30));
    let mut expected = json!(7);
    for _ in 0..30 {
        expected = json!([expected]);
    }
    assert_eq!(run(&arrays).await.return_value, expected);

    let negations = format!("return {}true;", "!".repeat(40));
    assert_eq!(run(&negations).await.return_value, json!(true));

    let powers = format!("return 2{};", " ** 1".repeat(40));
    assert_eq!(run(&powers).await.return_value, json!(2));

    let templates = format!("return {}7{};", "`${".repeat(20), "}`".repeat(20));
    assert_eq!(run(&templates).await.return_value, json!("7"));
}

/// Runs `code` on a thread of its own and waits at most `limit` for it, so a
/// parser that never finishes fails the test instead of hanging it.
fn run_within(code: String, limit: Duration) -> Result<SandboxResult, Box<dyn Error>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let result =
                runtime.block_on(SandboxRunner::new().run_code(&code, SandboxOptions::default()));
            let _ = tx.send(result);
        }
    });
    Ok(rx.recv_timeout(limit)?)
}

#[test]
fn nested_parentheses_are_parsed_in_linear_time() -> Result<(), Box<dyn Error>> {
    // Each `(a = ...)` level used to be parsed once as arrow parameters and
    // again as an expression: 2^40 steps here, for ever in practice.
    let code = format!("let a; return {}1{};", "(a = ".repeat(40), ")".repeat(40));
    let result = run_within(code, Duration::from_secs(30))?;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(1));
    Ok(())
}

#[tokio::test]
async fn arrow_functions_are_still_told_from_parenthesised_expressions() {
    let result = run(r#"
        const withDefaults = (a = (1), b = [2, (3)], c = { d: (4) }) => a + b[1] + c.d;
        const asyncArrow = async (x) => x * 2;
        const grouped = (1 + 2) * (3);
        const called = ((x) => x + 1)(1);
        return [withDefaults(), await asyncArrow(4), grouped, called];
        "#)
    .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!([8, 8, 9, 2]));

    // Arrow parameters must be names, as in JavaScript.
    let bad = run("const f = (1) => 2;").await;
    assert_eq!(
        bad.script_error.as_deref(),
        Some("Invalid destructuring assignment target")
    );
    let unclosed = run("const f = (a, b").await;
    assert!(unclosed.script_error.is_some());
}

/// A script of more than 200,000 tokens is refused before it is parsed, so
/// the tokens a script can make the host hold stay bounded. VMRunner has no
/// such limit; its isolate's memory bounds a script's source instead.
#[tokio::test]
async fn a_script_of_too_many_tokens_is_refused() {
    let result = run(&"1;".repeat(100_001)).await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Script exceeds maximum allowed token count")
    );
    let result = run(&format!("{}return 1;", "1;".repeat(99_990))).await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(1));
}
