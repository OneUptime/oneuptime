//! A script cannot make the parser recurse without bound: however it nests,
//! it gets a `SyntaxError` naming the depth limit, never a native stack
//! overflow (which aborts the whole host process, every other run with it).

use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

fn is_depth_error(result: &SandboxResult) -> bool {
    result
        .script_error
        .as_deref()
        .is_some_and(|e| e.starts_with("SyntaxError") && e.contains("maximum depth"))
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
