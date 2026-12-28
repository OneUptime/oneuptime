//! A script that is one long chain. Each `+ a`, `.b`, `()` or template is a level around all that
//! stands before it, and the parser, which reads them in a loop, does not count them as nesting:
//! a chain may be as deep as a script is long.

use ou_config::js_json;
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use serde_json::json;

/// About as many tokens as a script may have.
const TOKENS: usize = 190_000;

async fn run(code: &str) -> SandboxResult {
    SandboxRunner::new()
        .run_code(code, SandboxOptions::default())
        .await
}

/// The chains, each with its link.
fn chains() -> [(&'static str, String); 9] {
    [
        ("a", ".b", 2),
        ("a", "()", 2),
        ("a", ".b()", 4),
        ("a", "[0]()", 5),
        ("a", "`x`", 1),
        ("a", ".b`x`", 3),
        ("a", "?.b", 2),
        ("a", "+a", 2),
        ("1", "+1", 2),
    ]
    .map(|(start, link, tokens)| (link, format!("{start}{}", link.repeat(TOKENS / tokens))))
}

#[tokio::test]
async fn a_chain_that_runs_ends_with_a_value_or_an_error() {
    for (link, chain) in chains() {
        let ran = run(&format!(
            "let a = () => a; a.b = a; a[0] = a; return typeof ({chain});"
        ))
        .await;
        let ended = ran
            .script_error
            .unwrap_or_else(|| js_json::stringify(&ran.return_value));
        assert!(
            ["\"function\"", "\"number\"", "\"string\""].contains(&ended.as_str())
                || ended.contains("Maximum call stack size exceeded"),
            "{link}: {ended}"
        );
    }
}

#[tokio::test]
async fn a_chain_nobody_runs_is_let_go_of() {
    for (link, chain) in chains() {
        let ran = run(&format!("function never() {{ return {chain}; }} return 1;")).await;
        assert_eq!(ran.script_error, None, "{link}");
        assert_eq!(ran.return_value, json!(1), "{link}");
    }
}

/// A chain far longer than people write one runs to its end.
#[tokio::test]
async fn a_chain_of_a_thousand_calls_gives_its_value() {
    let ran = run(&format!(
        "class Sum {{ of = 0; add(n) {{ this.of += n; return this; }} }} return new Sum(){}.of;",
        ".add(2)".repeat(1_000)
    ))
    .await;
    assert_eq!(ran.script_error, None);
    assert_eq!(ran.return_value, json!(2_000));
}

/// What failed is named as the script has it, also where that never ran.
#[tokio::test]
async fn a_chain_an_error_names_is_named() {
    for (link, chain) in chains() {
        for failing in [
            format!("for (const each of false && {chain}) {{}}"),
            format!("(false && {chain})();"),
            format!("new (false && ({chain}))();"),
            format!("class Never extends (false && ({chain})) {{}}"),
        ] {
            let ran = run(&failing).await;
            let error = ran.script_error.unwrap_or_default();
            let start = failing.get(..20).unwrap_or_default();
            assert!(error.contains(" is not "), "{link}, {start}: {error}");
        }
    }
}
